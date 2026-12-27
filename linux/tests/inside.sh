#!/usr/bin/env bash
# The Linux install tests, run as root inside a booted throwaway test system (see run.sh).
# /tl/v1 and /tl/v2 hold install.sh and a bundle each (v2 is the upgrade); results go to /tl/out.
# Usage: inside.sh <name> <link: during|after>
# shellcheck disable=SC2016 # the single-quoted scripts run in their own shells
set -uo pipefail
name=$1 link_mode=$2
out=/tl/out/$name
mkdir -p "$out"
# shellcheck source=linux/tests/lib.sh
. /tl/lib.sh

# shellcheck disable=SC1091
echo "=== $name: $(. /etc/os-release && echo "$PRETTY_NAME") $(dpkg --print-architecture), $(uname -m)"
systemctl is-system-running --wait >/dev/null 2>&1 || true
for _ in $(seq 1 60); do systemctl is-active --quiet readsb.service tl-standin.service && break; sleep 1; done
check "existing receiver and stand-in are running" systemctl is-active --quiet readsb.service tl-standin.service
pid0=$(receiver_pid)
snapshot before

# ---------------------------------------------------------------- failure paths: nothing changes
cp "$B1" /tmp/tampered.tar.gz && printf 'x' >>/tmp/tampered.tar.gz
run_install bad-checksum "$V1/install.sh" --bundle /tmp/tampered.tar.gz --yes
check "wrong checksum: refused" [ $? = 1 ]
check "wrong checksum: says so" has "$out/bad-checksum.log" "SHA-256 checksum doesn't match"
check "wrong checksum: nothing changed" same_as_before bad-checksum

# Linking is with a code now: no password options in --help, and each one is refused with a pointer.
run_install help "$V1/install.sh" --help
for f in --new-account --sign-in --username --email --password-stdin --totp --recovery-code --feeder-name; do
  check "--help: no $f" bash -c "! grep -qF -- '$f' $out/help.log"
done
check "--help: says linking shows a link and a code" has "$out/help.log" "shows a link and a code"
check "--help: without a terminal it waits, use --no-link in provisioning scripts" bash -c "grep -q 'up to a day' $out/help.log && grep -q 'in provisioning scripts use --no-link' $out/help.log"
run_install refused--feeder-name "$V1/install.sh" --bundle "$B1" --yes --feeder-name pi
check "--feeder-name: refused, named on the website" bash -c "[ \"\$(grep -c . $out/refused--feeder-name.log)\" = 1 ] && grep -qx 'Stopped: --feeder-name is gone: you name the feeder on the website when you approve the code.' $out/refused--feeder-name.log"
for f in --password-stdin --sign-in "--username alice" "--email a@example.com" "--totp 123456" --new-account --recovery-code; do
  n=${f%% *}
  # shellcheck disable=SC2086 # the option and its value
  run_install "refused$n" "$V1/install.sh" --bundle "$B1" --yes $f
  check "$n: refused" [ $? = 1 ]
  check "$n: one line pointing to the code flow" bash -c "[ \"\$(grep -c . $out/refused$n.log)\" = 1 ] && grep -q '^Stopped: $n is no longer used: .*a link and a code' $out/refused$n.log"
done
check "password options: nothing changed" same_as_before password-options

# The antenna position is set on the website: no position options, each refused with that one line.
for f in --lat --lon --alt --no-position; do
  check "--help: no $f" bash -c "! grep -qF -- '$f' $out/help.log"
done
for f in "--lat -33.9" "--lon 151.2" "--alt 50" --no-position; do
  n=${f%% *}
  # shellcheck disable=SC2086 # the option and its value
  run_install "refused$n" "$V1/install.sh" --bundle "$B1" --yes $f
  check "$n: refused" [ $? = 1 ]
  check "$n: one line pointing to the website" bash -c "[ \"\$(grep -c . $out/refused$n.log)\" = 1 ] && grep -qxF '$POSITION_LINE' $out/refused$n.log"
done
check "position options: nothing changed" same_as_before position-options

run_install not-root runuser -u nobody -- "$V1/install.sh" --bundle "$B1" --yes
check "not root: refused with sudo advice" has "$out/not-root.log" "Run it again with sudo"

run_install template /tl/template-install.sh --bundle "$B1" --yes
check "unbuilt template: refused" has "$out/template.log" "unbuilt template"

run_install no-source "$V1/install.sh" --bundle "$B1" --yes --source 127.0.0.1:30999
check "no source: refused" [ $? = 1 ]
check "no source: says nothing is listening" has "$out/no-source.log" "Nothing is listening on 127.0.0.1:30999"
check "no source: gives the drop-in with the two options" has "$out/no-source.log" "ExecStart=/usr/bin/python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30005 --lat -33.8568 --lon 151.2153 --net --net-bo-port 30999"
check "no source: says how to edit it" has "$out/no-source.log" "sudo systemctl edit readsb"
check "no source: nothing changed" same_as_before no-source

systemd-run --quiet --unit tl-mlat python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30105 --mode mlat
systemd-run --quiet --unit tl-silent python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30106 --mode silent
systemd-run --quiet --unit tl-notime python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30107 --mode notime
sleep 2
run_install mlat-only "$V1/install.sh" --bundle "$B1" --yes --source 127.0.0.1:30105
check "MLAT-only source: refused" [ $? = 1 ]
check "MLAT-only source: says so" has "$out/mlat-only.log" "sends only MLAT results"
run_install no-timestamps "$V1/install.sh" --bundle "$B1" --yes --source 127.0.0.1:30107
check "source without timestamps: refused" has "$out/no-timestamps.log" "without the receiver's timestamps"
systemd-run --quiet --unit tl-idle python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30108 --mode idle
for _ in $(seq 50); do ss -ltn | grep -q 127.0.0.1:30108 && break; sleep 0.1; done
run_install idle-elsewhere "$V1/install.sh" --bundle "$B1" --yes --source 127.0.0.1:30108
check "no aircraft on another port: refused, not called junk" has "$out/idle-elsewhere.log" "no aircraft data arrived in 20 seconds"
run_install silent "$V1/install.sh" --bundle "$B1" --yes --source 127.0.0.1:30106
check "silent source: refused after 20 s" has "$out/silent.log" "no aircraft data arrived in 20 seconds"
systemctl stop tl-mlat tl-silent tl-notime tl-idle
check "source failures: nothing changed" same_as_before sources

receiver_hears idle
run_install quiet "$V1/install.sh" --bundle "$B1" </dev/null
check "no aircraft right now: goes on" has "$out/quiet.log" "hears no aircraft right now"
check "no aircraft right now: gets as far as asking" has "$out/quiet.log" "Run it again with --yes"
receiver_hears real
check "no aircraft right now: nothing changed" same_as_before quiet

run_install no-terminal "$V1/install.sh" --bundle "$B1" </dev/null
check "no terminal and no --yes: refused" has "$out/no-terminal.log" "Run it again with --yes"
check "no terminal: nothing changed" same_as_before no-terminal

# Another copy holds the lock: refused before any check (a broken source would be the old outcome).
exec 8>/run/oceania-feeder-install.lock
flock -n 8
run_install locked "$V1/install.sh" --bundle "$B1" --yes --source 127.0.0.1:30999
check "lock held by another copy: refused" has "$out/locked.log" "another copy of this script is running"
exec 8>&-
rm -f /run/oceania-feeder-install.lock

# A --server that isn't host[:port] never reaches the settings file.
run_install bad-server "$V1/install.sh" --bundle "$B1" --yes --no-link --source 127.0.0.1:30999 --server 'feed.test" evil = "x'
check "bad --server: refused" has "$out/bad-server.log" "--server must be a host name"
check "bad --server: nothing changed" same_as_before bad-server

# Too little free space is found before anything changes: in the temporary folder, and under /opt.
mkdir -p /tmp/tl-small && mount -t tmpfs -o size=20m tl-small /tmp/tl-small
TMPDIR=/tmp/tl-small run_install no-space-tmp "$V1/install.sh" --bundle "$B1" --yes --no-link
check "little space in the temporary folder: refused" [ $? = 1 ]
check "little space in the temporary folder: says so, and how much it needs" bash -c "grep -q 'Stopped: there is too little free space in /tmp/tl-small' $out/no-space-tmp.log && grep -q 'about 150 MB' $out/no-space-tmp.log && grep -q 'Nothing was changed' $out/no-space-tmp.log"
umount /tmp/tl-small && rmdir /tmp/tl-small
fb=$(fakebin df-opt '#!/bin/sh
case "$*" in */opt*) echo "Filesystem 1024-blocks Used Available Capacity Mounted on"; echo "/dev/tl 100000 95000 5000 95% /"; exit 0 ;; esac
exec /usr/bin/df "$@"' df)
PATH="$fb:$PATH" run_install no-space-opt "$V1/install.sh" --bundle "$B1" --yes --no-link
check "little space under /opt: refused" [ $? = 1 ]
check "little space under /opt: says so, and how much it needs" bash -c "grep -q 'Stopped: there is too little free space under /opt' $out/no-space-opt.log && grep -q 'about 60 MB' $out/no-space-opt.log && grep -q 'Nothing was changed' $out/no-space-opt.log"
check "little space: nothing changed" same_as_before no-space

# Only this computer's architecture is unpacked from the bundle.
fb=$(fakebin tar-log '#!/bin/sh
echo "$*" >>/var/tmp/tl-tar-args
exec /usr/bin/tar "$@"' tar)
rm -f /var/tmp/tl-tar-args
PATH="$fb:$PATH" run_install unpack "$V1/install.sh" --bundle "$B1" </dev/null
check "unpacking: this architecture's programs only" bash -c "grep -q 'bundle.tar.gz.*bin/oceania-feeder-linux-amd64' /var/tmp/tl-tar-args && ! grep -q arm64 /var/tmp/tl-tar-args"
rm -f /var/tmp/tl-tar-args

# Under-voltage from the kernel's rpi_volt sensor when vcgencmd is absent (a tampered bundle stops it after the checks).
mount -t tmpfs tl-hwmon /sys/class/hwmon && mkdir /sys/class/hwmon/hwmon9 &&
  echo rpi_volt >/sys/class/hwmon/hwmon9/name && echo 1 >/sys/class/hwmon/hwmon9/in0_lcrit_alarm
run_install hwmon "$V1/install.sh" --bundle /tmp/tampered.tar.gz --yes
umount /sys/class/hwmon
check "under-voltage from hwmon (no vcgencmd): warned" has "$out/hwmon.log" "too little power (under-voltage)"

# The receiver's settings aren't searched for a position any more, even when they hold one.
printf 'LAT=-33.86\nLON=151.21\nALTITUDE=50\n' >/etc/default/readsb
run_install no-probe "$V1/install.sh" --bundle "$B1" </dev/null
rm -f /etc/default/readsb
check "the receiver's position is not looked for or asked" bash -c "! grep -qi -e 'antenna position' -e latitude $out/no-probe.log && grep -q 'Run it again with --yes' $out/no-probe.log"
check "the plan says MLAT uses the location set on the website" has "$out/no-probe.log" "take part in MLAT, using the location you set for this feeder on the website"
check "settings probe: nothing changed" same_as_before no-probe

# Parts of an install (no user): the install refuses, --uninstall removes them.
mkdir -p /opt/oceania-feeder/bin /etc/oceania-feeder && touch /opt/oceania-feeder/bin/readsb /etc/oceania-feeder/feeder.toml
run_install partial "$V1/install.sh" --bundle "$B1" --yes
check "partial install: install refuses" has "$out/partial.log" "parts of an earlier oceania-feeder install are here"
run_install partial-uninstall "$V1/install.sh" --uninstall --yes
check "partial install: --uninstall removes it" same_as_before partial

# A failure after the user, files and units exist: `systemctl enable` fails.
fb=$(fakebin enable-fails '#!/bin/sh
[ "$1" = enable ] && { echo "Failed to enable unit (test)" >&2; exit 1; }
exec /usr/bin/systemctl "$@"' systemctl)
PATH="$fb:$PATH" run_install rollback "$V1/install.sh" --bundle "$B1" --yes --no-link
check "failed install: exits with an error" [ $? = 1 ]
check "failed install: says it was undone" has "$out/rollback.log" "what it had done is undone"
check "failed install: nothing left" same_as_before rollback

# A failure inside one of the install's steps (writing readsb.env): chown fails for that file.
fb=$(fakebin chown-fails '#!/bin/sh
case "$*" in *readsb.env*) echo "chown: changing ownership: Operation not permitted (test)" >&2; exit 1 ;; esac
exec /bin/chown "$@"' chown)
PATH="$fb:$PATH" run_install rollback-step "$V1/install.sh" --bundle "$B1" --yes --no-link
check "failed step: exits with an error" [ $? = 1 ]
check "failed step: says it was undone" has "$out/rollback-step.log" "what it had done is undone"
check "failed step: nothing left" same_as_before rollback-step

# oceania-feeder exits at once and keeps being restarted (an admin drop-in makes it exit 3), while readsb runs.
mkdir -p "$DROPIN"
printf '[Service]\nExecStart=\nExecStart=/bin/sh -c "exit 3"\n' >"$DROPIN/tl-crash.conf"
systemctl daemon-reload
run_install crash "$V1/install.sh" --bundle "$B1" --yes --no-link
rc=$?
check "crashing helper: install fails" [ "$rc" = 1 ]
check "crashing helper: names the service" has "$out/crash.log" "oceania-feeder-helper.service didn't start, or keeps restarting"
check "crashing helper: says it was undone" has "$out/crash.log" "what it had done is undone"
[ "$rc" = 1 ] || "$V1/install.sh" --uninstall --yes >/dev/null 2>&1 # (if it wrongly got through: clean up)
rm -f "$DROPIN/tl-crash.conf" && rmdir --ignore-fail-on-non-empty "$DROPIN" # (arm64 keeps its tl-qemu.conf)
systemctl daemon-reload
systemctl reset-failed oceania-feeder-helper.service 2>/dev/null
check "crashing helper: nothing left" same_as_before crash

# ---------------------------------------------------------------- install
fakebin clock '#!/bin/sh
echo no' timedatectl >/dev/null
printf '#!/bin/sh\necho throttled=0x50005\n' >/var/tmp/fake-clock/vcgencmd
chmod +x /var/tmp/fake-clock/vcgencmd
check "the tests run without a terminal" bash -c '! { : </dev/tty; } 2>/dev/null'
if [ "$link_mode" = during ]; then
  account=alice
  # No terminal: it still shows the link and the code, and waits for the approval.
  PATH="/var/tmp/fake-clock:$PATH" start_bg install "$V1/install.sh" --bundle "$B1" --yes --server feed.test:8443
  code=$(shown_code "$out/install.log")
  check "install: shows the link with the code" [ -n "$code" ]
  check "install: and where to enter the code" has "$out/install.log" "Or go to https://my.feed.test/link and enter: $code"
  check "install: asked as a Linux feeder, no Replace" [ "$(last_start feeder_kind) $(last_start replace_uuid)" = "linux None" ]
  sleep 7
  check "install: keeps waiting until the code is approved" kill -0 "$BG"
  check "install: MLAT is not started before linking" no_mlat_yet
  check "install: not linked before the approval" bash -c "! grep -q '^token' $CONFIG"
  approve --code "$code" --account "$account"
  finish_bg install
  rc=$?
  check "install: says it is linked" has "$out/install.log" "Linked. This computer feeds as \"Linux feeder 1\""
else
  account=bob
  # The script arrives on standard input, as with curl ... | sudo bash -s -- ...
  PATH="/var/tmp/fake-clock:$PATH" run_install install bash -s -- --bundle "$B1" --yes --server feed.test:8443 --no-link <"$V1/install.sh"
  rc=$?
fi
check "install: succeeds" [ "$rc" = 0 ]
check "install: clock warning (not synchronised), install continues" has "$out/install.log" "clock is not synchronised"
check "install: under-voltage warning" has "$out/install.log" "too little power right now (under-voltage)"
check "install: no position is offered or asked" bash -c "! grep -q -e 'Found the antenna position' -e Latitude $out/install.log"
check "install: lists the changes first" has "$out/install.log" "This will:"
if [ "$link_mode" = after ]; then
  check "--no-link: says how to link later" has "$out/install.log" "sudo /opt/oceania-feeder/install.sh --link"
  check "--no-link: not linked yet" bash -c "! grep -q '^token' $CONFIG"
  check "--no-link: no code asked for" [ "$(last_start feeder_kind)" = none ]
  check "--no-link: MLAT is not started before linking" no_mlat_yet
  check "--no-link: the MLAT service is installed, waiting" [ -f /etc/systemd/system/$MLAT_UNIT.service ]
  run_install status-unlinked /opt/oceania-feeder/install.sh --status
  check "--status before linking: MLAT starts once linked" has "$out/status-unlinked.log" "$MLAT_UNIT.service: not started (it starts once this receiver is linked)"
  start_bg link /opt/oceania-feeder/install.sh --link
  code=$(shown_code "$out/link.log")
  check "--link afterwards: shows the link with the code" [ -n "$code" ]
  approve --code "$code" --account "$account"
  finish_bg link
  check "--link afterwards: succeeds" [ $? = 0 ]
fi
check "linked: config has a token" grep -q '^token = "adsbfeed_' "$CONFIG"
uuid=$(sed -n 's/^uuid = "\(.*\)"/\1/p' "$CONFIG")
token=$(sed -n 's/^token = "\(.*\)"/\1/p' "$CONFIG")
for u in oceania-feeder-helper oceania-feeder-readsb $MLAT_UNIT; do
  check "$u: running" systemctl is-active --quiet "$u"
  check "$u: enabled" systemctl is-enabled --quiet "$u"
done
check "the installed script is the bundle's copy" grep -q '^BUNDLE_SHA256="installed-copy"' /opt/oceania-feeder/install.sh
run_install self-install /opt/oceania-feeder/install.sh --bundle "$B2" --yes
check "the installed copy doesn't install" has "$out/self-install.log" "the copy of the install script kept for"
check "user: system, no shell, no home" bash -c "getent passwd oceania-feeder | grep -Eq ':/nonexistent:/usr/sbin/nologin\$' && [ ! -e /nonexistent ] && [ \$(id -u oceania-feeder) -lt 1000 ]"
check "binaries: root 0755" bash -c '[ "$(stat -c "%U %G %a" /opt/oceania-feeder/bin/oceania-feeder /opt/oceania-feeder/bin/readsb | sort -u)" = "root root 755" ]'
check "mlat.env: root:oceania-feeder 0640" [ "$(stat -c '%U %G %a' /etc/oceania-feeder/mlat.env)" = "root oceania-feeder 640" ]
check "/etc/oceania-feeder: root:oceania-feeder 0750" [ "$(stat -c '%U %G %a' /etc/oceania-feeder)" = "root oceania-feeder 750" ]
check "feeder.toml: root:oceania-feeder 0640" [ "$(stat -c '%U %G %a' $CONFIG)" = "root oceania-feeder 640" ]
check "readsb.env: root:oceania-feeder 0640" [ "$(stat -c '%U %G %a' /etc/oceania-feeder/readsb.env)" = "root oceania-feeder 640" ]
check "state dir: oceania-feeder 0750" [ "$(stat -c '%U %G %a' /var/lib/oceania-feeder)" = "oceania-feeder oceania-feeder 750" ]
check "status.json is in the state dir" [ -f /var/lib/oceania-feeder/status.json ]
check "the service user can't write its settings" bash -c '! runuser -u oceania-feeder -- touch /etc/oceania-feeder/x 2>/dev/null'
hp=$(systemctl show -p MainPID --value oceania-feeder-helper) rp=$(systemctl show -p MainPID --value oceania-feeder-readsb)
mp=$(mlat_pid)
check "processes run as oceania-feeder" [ "$(ps -o user= -p "$hp" -p "$rp" -p "$mp" | sort -u | tr -d ' ')" = oceania-feeder ]
ss -Hltnup >"$out/listeners.txt"
cat "$out/listeners.txt"
check "our readsb listens on nothing" bash -c "! grep -q 'pid=$rp,' $out/listeners.txt"
check "MLAT listens on nothing" bash -c "! grep -q 'pid=$mp,' $out/listeners.txt"
# Only oceania-feeder sees the settings with the token: the other two services have no /etc/oceania-feeder.
check "oceania-feeder can read the settings with the token" nsenter -t "$hp" -m -- grep -q '^token = ' "$CONFIG"
check "readsb can't read the settings with the token" bash -c "! nsenter -t $rp -m -- cat $CONFIG >/dev/null 2>&1"
check "MLAT can't read the settings with the token" bash -c "! nsenter -t $mp -m -- cat $CONFIG >/dev/null 2>&1"
check "oceania-feeder listens on 127.0.0.1 (30604, 30647) and the local network only for the map (8504)" bash -c "[ \"\$(grep 'pid=$hp,' $out/listeners.txt | awk '{print \$5}' | sort | tr '\n' ' ')\" = '*:8504 127.0.0.1:30604 127.0.0.1:30647 ' ]"
# The local map, on the local network: tar1090, the aircraft our readsb writes, the Network page.
# mapget <path> [method]: prints "<status>" on the first line, the headers, a blank line, the body.
mapget() {
  python3 - "$1" "${2:-GET}" <<'PY'
import http.client, sys
c = http.client.HTTPConnection("127.0.0.1", 8504, timeout=5)
try:
    c.request(sys.argv[2], sys.argv[1])
    r = c.getresponse()
    print(r.status)
    for k, v in r.getheaders(): print(f"{k}: {v}")
    print()
    sys.stdout.write(r.read().decode("utf-8", "replace"))
except Exception as e:
    print(0); print(); print(e)
PY
}
export -f mapget
for _ in $(seq 30); do [ "$(mapget / | head -n1)" = 200 ] && break; sleep 1; done
check "map: tar1090's page" bash -c "mapget / | grep -q '<title>'"
check "map: the no-receiver banner is in its config.js" bash -c "mapget /config.js | grep -q 'feeder-banner'"
check "map: the aircraft list (db2)" [ "$(mapget /db2/icao_aircraft_types2.js | head -n1)" = 200 ]
check "map: the Network page" bash -c "mapget /network/ | grep -q '<h1>Network</h1>'"
for _ in $(seq 20); do [ -s /run/oceania-feeder-map/aircraft.json ] && break; sleep 1; done
mapget /data/aircraft.json >"$out/map-aircraft.txt"
check "map: our readsb writes aircraft.json, served as is" bash -c "[ -s /run/oceania-feeder-map/aircraft.json ] && head -n1 $out/map-aircraft.txt | grep -qx 200 && grep -qi '^content-type: application/json' $out/map-aircraft.txt && ! grep -qi 'stand-in' $out/map-aircraft.txt"
check "map: the receiver writes, so no banner" bash -c "mapget /api/config | grep -q '\"dongle\":\"ok\"'"
check "map: nothing of the link or the settings" bash -c "[ \"\$(mapget /api/link | head -n1)\" = 404 ] && [ \"\$(mapget /api/link/start POST | head -n1)\" = 405 ] && ! mapget /../../etc/oceania-feeder/feeder.toml | grep -q token"
check "map files: all root's, none writable by others" bash -c '[ -f /opt/oceania-feeder/map/index.html ] && [ -z "$(find /opt/oceania-feeder/map \( ! -user root -o ! -group root -o -perm /022 \) -print -quit)" ]'
tr '\0' ' ' </proc/"$rp"/cmdline >"$out/readsb-cmdline.txt"
cat "$out/readsb-cmdline.txt"; echo
check "readsb: net-only, source, output with the feeder ID, no position" grep -qx -- "/opt/oceania-feeder/bin/readsb --net-only --quiet --net-connector 127.0.0.1,30005,beast_in --net-connector 127.0.0.1,30604,beast_reduce_plus_out,uuid=$uuid --net-connector-delay 5 --write-json /run/oceania-feeder-map --write-json-every 1 " "$out/readsb-cmdline.txt"
tr '\0' ' ' </proc/"$mp"/cmdline >"$out/mlat-cmdline.txt"
cat "$out/mlat-cmdline.txt"; echo
check "MLAT: the receiver's Beast output in, oceania-feeder's MLAT port out, the feeder ID, a placeholder position, no results" grep -qx -- "/opt/oceania-feeder/bin/oceania-feeder mlat --input 127.0.0.1:30005 --server 127.0.0.1:30647 --user $uuid --uuid $uuid --lat 90 --lon 0 --alt 0 --stats /run/oceania-feeder-mlat/stats.json " "$out/mlat-cmdline.txt"
bf=$(beast_file)
check "data arrives at the server" wait_growth "$bf" 0 60
check "the server saw our token over wss, with our user agent" python3 -c "
import json,sys
ev=[json.loads(l) for l in open('$STANDIN/connections.jsonl')]
ok=[e for e in ev if e.get('path')=='/feed/beast' and e.get('status')==101 and e.get('token')=='$token' and e.get('user_agent','').startswith('oceania-feeder/')]
sys.exit(0 if ok else 1)"
check "the stream has readsb's UUID preamble for this feeder" python3 -c "
import sys; d=open('$bf','rb').read(); sys.exit(0 if b'\x1a\xe4'+b'$uuid' in d else 1)"
check "the stream has the receiver's aircraft (7C1234)" python3 -c "
import sys; d=open('$bf','rb').read().replace(b'\x1a\x1a', b'\x1a'); sys.exit(0 if bytes.fromhex('8d7c1234') in d else 1)"
check "MLAT reached the server's MLAT path through oceania-feeder, with this feeder's ID in its handshake" wait_mlat_handshake "$uuid" 0 60
check "MLAT: signed in with the feeder's token over wss" grep -q "\"path\": \"/feed/mlat\", \"token\": \"$token\".*\"status\": 101" "$STANDIN/connections.jsonl"
check "install: says the position is set on the website (MLAT is waiting for it)" grep -qxF "$POSITION_LINE" "$out/$([ "$link_mode" = during ] && echo install || echo link).log"
run_install status /opt/oceania-feeder/install.sh --status
check "--status: the three services running, connected" bash -c "grep -q 'oceania-feeder-readsb.service: running' $out/status.log && grep -q '$MLAT_UNIT.service: running' $out/status.log && grep -q 'Connected to feed.test' $out/status.log"
check "--status: MLAT is waiting for the location, with where to set it" has "$out/status.log" "MLAT is waiting for this feeder's location: set it at https://my.feed.test (your feeder → Set location)."
check "--status: one MLAT sync line, waiting" bash -c "[ \"\$(grep -c '^  MLAT sync: ' $out/status.log)\" = 1 ] && grep -qx '  MLAT sync: not yet (see the MLAT line below)' $out/status.log"

# Remote ID from this computer's Bluetooth: installed always, off here (no Bluetooth), on and off
# by choice, and the choice kept by a re-run.
RID=oceania-feeder-rid.service
check "rid: the service is installed, off where there is no Bluetooth" bash -c "[ -f /etc/systemd/system/$RID ] && [ ! -e /etc/oceania-feeder/rid.env ] && ! systemctl is-enabled --quiet $RID"
check "--status: rid says it is off" has "$out/status.log" "$RID: off (no Bluetooth, or --rid off)"
run_install rid-bad "$V1/install.sh" --bundle "$B1" --yes --rid maybe
check "rid: --rid needs on or off" bash -c "grep -q -- '--rid needs on or off, not: maybe' $out/rid-bad.log && [ ! -e /etc/oceania-feeder/rid.env ]"
run_install rid-on "$V1/install.sh" --bundle "$B1" --yes --rid on
check "rid on: says so, listen-only" has "$out/rid-on.log" "feed drones' Remote ID heard on this computer's Bluetooth"
check "rid on: settings root:oceania-feeder 0640, the service enabled and running" bash -c "grep -qx RID=on /etc/oceania-feeder/rid.env && [ \"\$(stat -c '%U %G %a' /etc/oceania-feeder/rid.env)\" = 'root oceania-feeder 640' ] && systemctl is-enabled --quiet $RID && systemctl is-active --quiet $RID"
run_install rid-keep "$V1/install.sh" --bundle "$B1" --yes
check "rid: a re-run keeps it on" bash -c "grep -qx RID=on /etc/oceania-feeder/rid.env && systemctl is-active --quiet $RID"
run_install rid-off "$V1/install.sh" --bundle "$B1" --yes --rid off
check "rid off: stopped and not started at boot, the choice kept" bash -c "grep -qx RID=off /etc/oceania-feeder/rid.env && ! systemctl is-enabled --quiet $RID && ! systemctl is-active --quiet $RID"

# Linking again keeps this feeder: the page offers Replace for its UUID, and the token is new.
mp=$(mlat_pid) n_hs=$(mlat_handshakes "$uuid")
start_bg relink /opt/oceania-feeder/install.sh --link
code=$(shown_code "$out/relink.log")
check "re-link: shows a new code" [ -n "$code" ]
check "re-link: says the page offers to keep this feeder (Replace)" has "$out/relink.log" "keep it (Replace)"
check "re-link: asks for Replace of this feeder ($uuid)" [ "$(last_start replace_uuid)" = "$uuid" ]
approve --code "$code" --account "$account" --replace
finish_bg relink
check "re-link: succeeds" [ $? = 0 ]
check "re-link: same feeder ID" grep -q "^uuid = \"$uuid\"" "$CONFIG"
old_token=$token
token=$(sed -n 's/^token = "\(.*\)"/\1/p' "$CONFIG")
check "re-link: a new token" bash -c "[ -n '$token' ] && [ '$token' != '$old_token' ]"
check "re-link: settings still root:oceania-feeder 0640" [ "$(stat -c '%U %G %a' $CONFIG)" = "root oceania-feeder 640" ]
check "re-link: feeds with the new token" feed_with_token "$token" 60
check "re-link: readsb keeps the feeder ID" grep -q -- "uuid=$uuid" /etc/oceania-feeder/readsb.env
check "re-link: MLAT restarted and running" bash -c "systemctl is-active --quiet $MLAT_UNIT && [ \"\$(systemctl show -p MainPID --value $MLAT_UNIT)\" != '$mp' ]"
check "re-link: MLAT handshake again with the same feeder ID" wait_mlat_handshake "$uuid" "$n_hs" 60

# Deny on the website: the receiver stays linked as it was, and the script says so.
start_bg deny /opt/oceania-feeder/install.sh --link
code=$(shown_code "$out/deny.log")
approve --code "$code" --account "$account" --deny
finish_bg deny
check "denied re-link: fails" [ $? = 1 ]
check "denied re-link: says it is still linked and feeding" has "$out/deny.log" "Linking didn't finish. This receiver is still linked as $uuid and keeps feeding."
check "denied re-link: same feeder ID and token" bash -c "grep -q '^uuid = \"$uuid\"' $CONFIG && grep -qF 'token = \"$token\"' $CONFIG"

# A feeder ID but no token (the link was taken out of the file): the script's own advice, Replace offered.
sed -i '/^token = /d' "$CONFIG"
start_bg no-token /opt/oceania-feeder/install.sh --link
code=$(shown_code "$out/no-token.log")
check "ID without token: offers Replace for $uuid" [ "$(last_start replace_uuid)" = "$uuid" ]
check "ID without token: the script's advice, not oceania-feeder's" bash -c "grep -q 'has a feeder ID ($uuid) but no link' $out/no-token.log && ! grep -q 'oceania-feeder link' $out/no-token.log"
approve --code "$code" --account "$account" --replace
finish_bg no-token
check "ID without token: linked" [ $? = 0 ]
check "ID without token: same feeder ID, a token again" bash -c "grep -q '^uuid = \"$uuid\"' $CONFIG && grep -q '^token = \"adsbfeed_' $CONFIG"

# A damaged settings file (doesn't parse): --link doesn't loop on it but links as a new feeder.
printf 'server = "feed.test:8443"\ntoken = "adsbfeed_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"\nuuid = "%s"\nbeast_port = [oops\n' "$uuid" >"$CONFIG"
start_bg damaged /opt/oceania-feeder/install.sh --link --server feed.test:8443
code=$(shown_code "$out/damaged.log")
check "damaged settings: shows a code" [ -n "$code" ]
check "damaged settings: says it links as a new feeder" has "$out/damaged.log" "The settings file has no usable feeder; linking as a new feeder instead."
approve --code "$code" --account "$account"
finish_bg damaged
check "damaged settings: linked" [ $? = 0 ]
old_uuid=$uuid
uuid=$(sed -n 's/^uuid = "\(.*\)"/\1/p' "$CONFIG")
token=$(sed -n 's/^token = "\(.*\)"/\1/p' "$CONFIG")
check "damaged settings: a valid file with a new feeder" bash -c "[ -n '$uuid' ] && [ '$uuid' != '$old_uuid' ] && ! grep -q oops $CONFIG && grep -q '^token = \"adsbfeed_' $CONFIG"
check "damaged settings: feeds with the new token" feed_with_token "$token" 60
check "damaged settings: readsb has the new feeder ID" grep -q -- "uuid=$uuid" /etc/oceania-feeder/readsb.env
check "damaged settings: MLAT runs with the new feeder ID" bash -c "tr '\0' ' ' </proc/\$(systemctl show -p MainPID --value $MLAT_UNIT)/cmdline | grep -q -- '--user $uuid --uuid $uuid '"
check "damaged settings: MLAT handshake with the new feeder ID" wait_mlat_handshake "$uuid" 0 60

# The owner sets the location on the website: MLAT connects (oceania-feeder restarted so the test
# doesn't sit out its 2-minute wait), and --status shows the sync line from MLAT's statistics.
touch "$STANDIN/location-$uuid"
systemctl restart oceania-feeder-helper
# (Not stats.json by itself: it may still hold figures from before that restart.)
for _ in $(seq 1 90); do
  now=$(/opt/oceania-feeder/install.sh --status 2>/dev/null)
  if grep -q 'MLAT sync: synchronised' <<<"$now" && grep -A1 '^MLAT:' <<<"$now" | grep -q 'Connected to'; then break; fi
  sleep 1
done
run_install status-synced /opt/oceania-feeder/install.sh --status
check "location set: --status shows MLAT connected" bash -c "grep -A1 '^MLAT:' $out/status-synced.log | grep -q 'Connected to feed.test'"
check "location set: --status shows the sync line with the peers" grep -qx '  MLAT sync: synchronised with 3 nearby receivers' "$out/status-synced.log"
bf=$(beast_file)
check "no token is in any log line" bash -c "! journalctl --no-pager 2>/dev/null | grep -qF -e '$token' -e '$old_token' && ! grep -rqF -e '$token' -e '$old_token' $out/*.log"
check "no device code is shown or logged" bash -c "journalctl --no-pager >$out/journal-now.txt 2>/dev/null; [ -s $STANDIN/device-codes.txt ] && ! grep -qF -f $STANDIN/device-codes.txt $out/journal-now.txt $out/*.log"
check "the existing receiver kept running untouched" [ "$(receiver_pid)" = "$pid0" ]
systemd-analyze security --no-pager oceania-feeder-helper.service oceania-feeder-readsb.service $MLAT_UNIT.service 2>/dev/null |
  grep -E 'Overall exposure|→' | tail -n 6 >"$out/security.txt" || true
ps -o rss=,args= -p "$(systemctl show -p MainPID --value oceania-feeder-helper)" -p "$rp" -p "$(mlat_pid)" >"$out/memory.txt"
echo "resident memory (KiB):"; cat "$out/memory.txt"

# ---------------------------------------------------------------- upgrades that fail
v1_version=$(cat /opt/oceania-feeder/VERSION)
our_tree >"$out/tree-v1"
hp=$(systemctl show -p MainPID --value oceania-feeder-helper)
# The backup of the installed version can't be made.
fb=$(fakebin backup-fails '#!/bin/sh
case "$*" in */backup*) echo "cp: cannot create (test)" >&2; exit 1 ;; esac
exec /usr/bin/cp "$@"' cp)
PATH="$fb:$PATH" run_install backup-fails "$V2/install.sh" --bundle "$B2" --yes </dev/null
check "backup fails: exits with an error" [ $? = 1 ]
check "backup fails: says nothing was changed" stopped_has "$out/backup-fails.log" "Nothing was changed"
check "backup fails: doesn't send to --uninstall" stopped_lacks "$out/backup-fails.log" "--uninstall"
our_tree >"$out/tree-backup-fails"
check "backup fails: everything as it was" diff -u "$out/tree-v1" "$out/tree-backup-fails"
check "backup fails: oceania-feeder not restarted" [ "$(systemctl show -p MainPID --value oceania-feeder-helper)" = "$hp" ]

# The new version's oceania-feeder keeps crashing (an admin drop-in makes it exit 3 when the new version is installed).
mkdir -p "$DROPIN"
printf '[Service]\nExecStart=\nExecStart=/bin/sh -c "grep -qx %s /opt/oceania-feeder/VERSION && exit 3; exec /opt/oceania-feeder/bin/oceania-feeder --config /etc/oceania-feeder/feeder.toml --state-dir /var/lib/oceania-feeder run"\n' \
  "$(cat "$V2"/VERSION)" >"$DROPIN/tl-crash.conf"
systemctl daemon-reload
systemctl restart oceania-feeder-helper
run_install bad-upgrade "$V2/install.sh" --bundle "$B2" --yes </dev/null
check "upgrade, new helper crashing: fails" [ $? = 1 ]
check "upgrade, new helper crashing: names the service" has "$out/bad-upgrade.log" "oceania-feeder-helper.service didn't start, or keeps restarting"
check "upgrade, new helper crashing: the earlier version is back" has "$out/bad-upgrade.log" "the version that was here before is back and running"
our_tree >"$out/tree-bad-upgrade"
check "upgrade, new helper crashing: programs, units, licences, script and settings as before" diff -u "$out/tree-v1" "$out/tree-bad-upgrade"
check "upgrade, new helper crashing: oceania-feeder running" systemctl is-active --quiet oceania-feeder-helper
check "upgrade, new helper crashing: version $v1_version" [ "$(cat /opt/oceania-feeder/VERSION)" = "$v1_version" ]
rm -f "$DROPIN/tl-crash.conf" && rmdir --ignore-fail-on-non-empty "$DROPIN" # (arm64 keeps its tl-qemu.conf)
systemctl daemon-reload
systemctl restart oceania-feeder-helper

# ---------------------------------------------------------------- re-run: upgrade, same identity
systemctl disable --quiet oceania-feeder-readsb # the owner turned it off at boot: an upgrade keeps that
# As the oldest installs are: no MLAT service, no mlat.env, and a position in readsb.env.
systemctl disable --quiet --now $MLAT_UNIT
rm -rf /etc/systemd/system/$MLAT_UNIT.service /opt/oceania-feeder/mlat /etc/oceania-feeder/mlat.env
systemctl daemon-reload
printf 'READSB_POSITION=--lat -33.8568 --lon 151.2153\nFEEDER_LAT=-33.8568\nFEEDER_LON=151.2153\nFEEDER_ALT=580\n' >>/etc/oceania-feeder/readsb.env
# That upgrade fails because the new MLAT service keeps exiting (an admin drop-in): everything of
# The old install is back, and nothing of MLAT stays, not even a failed unit.
our_tree >"$out/tree-011"
MLAT_DROPIN=/etc/systemd/system/$MLAT_UNIT.service.d
mkdir -p "$MLAT_DROPIN"
printf '[Service]\nExecStart=\nExecStart=/bin/sh -c "exit 3"\n' >"$MLAT_DROPIN/tl-crash.conf"
systemctl daemon-reload
run_install bad-upgrade-011 "$V2/install.sh" --bundle "$B2" --yes </dev/null
check "upgrade from an install without MLAT, MLAT crashing: fails" [ $? = 1 ]
check "upgrade from an install without MLAT, MLAT crashing: names the service" has "$out/bad-upgrade-011.log" "$MLAT_UNIT.service didn't start, or keeps restarting"
check "upgrade from an install without MLAT, MLAT crashing: the earlier version is back" has "$out/bad-upgrade-011.log" "the version that was here before is back and running"
our_tree >"$out/tree-bad-upgrade-011"
check "upgrade from an install without MLAT, MLAT crashing: programs, units and settings (readsb.env too) as before" diff -u "$out/tree-011" "$out/tree-bad-upgrade-011"
check "upgrade from an install without MLAT, MLAT crashing: no MLAT unit, program or settings left" bash -c "[ ! -e /etc/systemd/system/$MLAT_UNIT.service ] && [ ! -e /opt/oceania-feeder/mlat ] && [ ! -e /etc/oceania-feeder/mlat.env ] && ! systemctl is-enabled --quiet $MLAT_UNIT 2>/dev/null"
check "upgrade from an install without MLAT, MLAT crashing: no failed MLAT service left behind" bash -c "! systemctl --failed --no-legend --all | grep -q $MLAT_UNIT && ! systemctl list-units --all --no-legend | grep -q $MLAT_UNIT"
check "upgrade from an install without MLAT, MLAT crashing: version $v1_version" [ "$(cat /opt/oceania-feeder/VERSION)" = "$v1_version" ]
check "upgrade from an install without MLAT, MLAT crashing: Beast data still arrives" wait_growth "$bf" "$(size_of "$bf")" 60
rm -f "$MLAT_DROPIN/tl-crash.conf" && rmdir --ignore-fail-on-non-empty "$MLAT_DROPIN" # (arm64 keeps its tl-qemu.conf)
systemctl daemon-reload
# As in old installs: MLAT was a Python program in a folder of its own.
mkdir -p /opt/oceania-feeder/mlat/bin && echo old >/opt/oceania-feeder/mlat/bin/python3.11
# ... and the program was called feed-helper (what runs keeps running: only the name changes).
mv /opt/oceania-feeder/bin/oceania-feeder /opt/oceania-feeder/bin/feed-helper
sed -i 's#/bin/oceania-feeder #/bin/feed-helper #' /etc/systemd/system/oceania-feeder-*.service
systemctl daemon-reload
n_hs=$(mlat_handshakes "$uuid")
before=$(size_of "$bf")
receiver_hears idle
run_install quiet-upgrade "$V2/install.sh" --bundle "$B2" </dev/null
check "upgrade with no aircraft right now: goes on, gets as far as asking" bash -c "grep -q 'hears no aircraft right now' $out/quiet-upgrade.log && grep -q 'Run it again with --yes' $out/quiet-upgrade.log"
receiver_hears real
run_install upgrade "$V2/install.sh" --bundle "$B2" --yes </dev/null
check "upgrade: succeeds" [ $? = 0 ]
check "upgrade: says it upgraded and kept the identity" bash -c "grep -q 'Upgraded to oceania-feeder' $out/upgrade.log && grep -q 'linked already (feeder ID $uuid)' $out/upgrade.log"
check "upgrade: same feeder ID and token" bash -c "grep -q '^uuid = \"$uuid\"' $CONFIG && grep -qF 'token = \"$token\"' $CONFIG"
check "upgrade: new version installed" [ "$(cat /opt/oceania-feeder/VERSION)" = "$(cat "$V2"/VERSION)" ]
check "upgrade: the Python program of earlier versions is gone" [ ! -e /opt/oceania-feeder/mlat ]
check "upgrade: the program under its earlier name is gone, and no service names it" bash -c "[ ! -e /opt/oceania-feeder/bin/feed-helper ] && ! grep -q feed-helper /etc/systemd/system/oceania-feeder-*.service"
check "upgrade: services restarted" [ "$(systemctl show -p MainPID --value oceania-feeder-helper)" != "$hp" ]
check "upgrade: source kept, the old position dropped from the settings" bash -c "grep -qx 'READSB_SOURCE=127.0.0.1,30005' /etc/oceania-feeder/readsb.env && ! grep -q -e LAT -e POSITION -e 35.3069 /etc/oceania-feeder/readsb.env"
check "upgrade from an install without MLAT: adds the MLAT service, enabled and running" bash -c "systemctl is-active --quiet $MLAT_UNIT && systemctl is-enabled --quiet $MLAT_UNIT"
check "upgrade from an install without MLAT: MLAT handshake with the feeder ID" wait_mlat_handshake "$uuid" "$n_hs" 60
check "upgrade: says the three services" has "$out/upgrade.log" "add the MLAT service"
check "upgrade: data still arrives" wait_growth "$bf" "$before" 60
check "upgrade: the existing receiver kept running" [ "$(receiver_pid)" = "$pid0" ]
check "upgrade: keeps readsb disabled at boot, as the owner set it" [ "$(systemctl is-enabled oceania-feeder-readsb)" = disabled ]
check "upgrade: keeps oceania-feeder enabled" systemctl is-enabled --quiet oceania-feeder-helper
systemctl enable --quiet oceania-feeder-readsb

# ---------------------------------------------------------------- uninstall
run_install uninstall /opt/oceania-feeder/install.sh --uninstall --yes
check "uninstall: succeeds" [ $? = 0 ]
check "uninstall: no oceania-feeder units, processes or user left" bash -c "! systemctl list-units --all --no-legend | grep -q oceania && ! pgrep -u oceania-feeder >/dev/null 2>&1 && ! getent passwd oceania-feeder && ! getent group oceania-feeder"
check "uninstall: everything as before" same_as_before uninstall
check "uninstall: the existing receiver kept running untouched" [ "$(receiver_pid)" = "$pid0" ]
run_install uninstall-again "$V1/install.sh" --uninstall --yes
check "uninstall again: nothing to remove" has "$out/uninstall-again.log" "there is nothing to remove"

echo "=== $name: $PASS passed, $FAIL failed"
echo "$PASS $FAIL" >"$out/result"
[ "$FAIL" = 0 ]
