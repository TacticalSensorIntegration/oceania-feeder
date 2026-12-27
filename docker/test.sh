#!/usr/bin/env bash
# Tests the Docker feeder as shipped (make docker-test): builds the image from a test bundle with compose.yaml and
# runs it next to the stand-in server and receiver of the Linux tests, sharing that container's network (which has
# no way out). Run linux/tests/run.sh first: it makes the test bundle and the stand-in's image.
# BUNDLE: another test bundle to use.
# shellcheck disable=SC2016,SC2086 # $C and $H are commands with arguments; the rest is for inner shells
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(cd "$here/.." && pwd)/dist/linux-test
dir=$(mktemp -d)
PASS=0 FAIL=0
check() { local w=$1; shift; if "$@"; then PASS=$((PASS + 1)); echo "PASS $w"; else FAIL=$((FAIL + 1)); echo "FAIL $w"; fi; }
bundle=${BUNDLE:-$(ls "$work"/v1/oceania-feeder-*-linux.tar.gz)}
img=$(docker image ls --format '{{.CreatedAt}}\t{{.Repository}}:{{.Tag}}' 'tl-sys-debian13' | sort | tail -n1 | cut -f2)
[ -n "$img" ] || { echo "run linux/tests/run.sh first" >&2; exit 1; }
tar -xzf "$bundle" -C "$dir" --strip-components=1
cd "$dir/docker"
mkdir "$dir/usb" "$dir/no-dbus" # no Bluetooth service, whatever this computer has
cat >test.yaml <<Y
services:
  feeder:
    container_name: tl-docker-feeder
    network_mode: "container:tl-docker-host"
    environment: { SERVER: "feed.test:8443", TEST_SYS_USB: /usb }
    volumes: ["$dir/usb:/usb:ro", "$dir/ca.pem:/usr/local/share/oceania-feeder-test/ca.pem:ro", "$dir/no-dbus:/host-dbus:ro"]
Y
C="docker compose -p tl-docker -f compose.yaml -f test.yaml"
cleanup() {
  $C down -v --rmi all >/dev/null 2>&1 || true
  docker rm -f tl-docker-host >/dev/null 2>&1 || true
  rm -rf "$dir"
}
trap cleanup EXIT
H="docker exec tl-docker-host"
log() { $C logs --no-log-prefix feeder 2>&1; }
logged() { for _ in $(seq "${2:-40}"); do log | grep -F -- "$1" >/dev/null && return 0; sleep 1; done; log | tail -20; return 1; }
hosted() { for _ in $(seq 40); do $H sh -c "$1" >/dev/null 2>&1 && return 0; sleep 1; done; return 1; }

docker rm -f tl-docker-host >/dev/null 2>&1 || true
docker run -d --name tl-docker-host --network none --add-host feed.test:127.0.0.1 --init "$img" \
  python3 /usr/local/lib/tl/server_sim.py --cert /usr/local/lib/tl/server.pem --key /usr/local/lib/tl/server.key \
  --listen 127.0.0.1:8443 --state /var/lib/tl-standin >/dev/null
docker cp -q tl-docker-host:/usr/local/share/oceania-feeder-test/ca.pem "$dir/ca.pem"
chmod 0644 "$dir/ca.pem"

check "compose.yaml: the image builds and starts" $C up -d --quiet-pull
check "nothing to read: says so and waits" logged "No receiver answers on 127.0.0.1:30005 and no RTL-SDR dongle is plugged in"
docker exec -d tl-docker-host python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30005
check "an existing receiver is found and used" logged "Aircraft data comes from: 127.0.0.1:30005"
check "shows a code to approve" logged "and enter: "
code=$(log | sed -n 's/.*and enter: \([A-Z0-9-]*\).*/\1/p' | tail -n1)
check "the code is approved" $H python3 /usr/local/lib/tl/server_sim.py approve --code "$code" --account alice
check "linked" logged "Linked as feeder "
uuid=$(log | sed -n 's/^Linked as feeder \(.*\)\.$/\1/p' | tail -n1)
check "aircraft data reaches the server" hosted "[ -s /var/lib/tl-standin/beast-$uuid.bin ]"
check "MLAT reaches the server, with this feeder's ID" hosted "grep mlat_handshake /var/lib/tl-standin/connections.jsonl | grep -qF $uuid"
status_says() { # for up to 40 seconds; shows the last answer if it never does
  local s=""
  for _ in $(seq 40); do s=$($C exec -T feeder oceania-feeder status 2>&1 || true); grep -q "$1" <<<"$s" && return 0; sleep 1; done
  echo "$s"
  return 1
}
check "status: connected" status_says 'Beast: *Connected'
token=$($C exec -T feeder sed -n 's/^token = "\(.*\)"/\1/p' /etc/oceania-feeder/feeder.toml)
check "the settings are for root only" [ "$($C exec -T feeder stat -c %a /etc/oceania-feeder/feeder.toml)" = 600 ]
check "the token is not in the log" bash -c "[ -n '$token' ] && ! $C logs 2>&1 | grep -qF '$token'"
check "listens on 127.0.0.1 only, but for the local map" bash -c "[ \"\$($H ss -ltnH | awk '{print \$4}' | grep -v '^127\.0\.0\.' | sed 's/.*://' | sort -u)\" = 8504 ]"
get() { $H python3 -c "import sys, urllib.request; sys.stdout.write(urllib.request.urlopen('http://127.0.0.1:8504$1', timeout=5).read().decode())"; }
check "the local map is served" bash -c "$(declare -f get); H='$H'; get / | grep -qi tar1090 && get /network/ | grep -qi '<html'"
check "the local map has this receiver's aircraft" hosted "python3 -c \"import json, urllib.request; d = json.load(urllib.request.urlopen('http://127.0.0.1:8504/data/aircraft.json', timeout=5)); assert d['aircraft']\""
check "no capabilities" bash -c "$C exec -T feeder grep -q '^CapEff:.*0000000000000000' /proc/self/status"

$C exec -T feeder bash -c 'for p in /proc/[0-9]*; do [ "$(cat $p/comm 2>/dev/null)" != oceania-feeder ] || kill -9 "${p#/proc/}"; done' || true
check "a program that dies is started again" logged "oceania-feeder stopped (exit code 137)"
before=$(date +%s)
$C stop -t 30 >/dev/null 2>&1
check "stops promptly" [ $(($(date +%s) - before)) -lt 10 ]

# Started again before the receiver: it waits for it and leaves a dongle alone.
$H pkill -f receiver_sim.py
mkdir "$dir/usb/1-1" && echo 0bda >"$dir/usb/1-1/idVendor" && echo 2838 >"$dir/usb/1-1/idProduct" && echo 00001090 >"$dir/usb/1-1/serial"
$C up -d --force-recreate >/dev/null 2>&1
check "after a restart: the same source, though a dongle is there and the receiver is not" logged "Aircraft data comes from: 127.0.0.1:30005"
check "after a restart: still linked, as the same feeder" logged "Linked as feeder $uuid."
check "after a restart: doesn't use the dongle" bash -c "! $C logs 2>&1 | grep -q '^.*receiver stopped'"

# A dongle (listed only, so the receiver can't open it) with no receiver.
SOURCE=dongle DEVICE=00001090 $C up -d --force-recreate >/dev/null 2>&1
check "SOURCE=dongle: used" logged "Aircraft data comes from: dongle"
check "a dongle that can't be opened: says what to do" logged "If another program uses the dongle, stop it"
$C down -v >/dev/null 2>&1
$C up -d >/dev/null 2>&1
check "first start with a dongle and no receiver: the dongle" logged "Aircraft data comes from: dongle"
$C down -v >/dev/null 2>&1
cp -r "$dir/usb/1-1" "$dir/usb/1-2" && echo 00000978 >"$dir/usb/1-2/serial" && echo 00000001 >"$dir/usb/1-1/serial"
$C up -d >/dev/null 2>&1
check "two unlabelled dongles: asks for DEVICE" logged "Set DEVICE to the serial"
running() { $C exec -T feeder bash -c 'for p in /proc/[0-9]*/cmdline; do tr "\0" " " <"$p" 2>/dev/null; echo; done'; }
runs() { for _ in $(seq "${2:-40}"); do [[ $(running) == *"$1"* ]] && return 0; sleep 1; done; running; return 1; }
approve_now() { # a new link, as the settings were removed
  logged "and enter: " || return 1
  $H python3 /usr/local/lib/tl/server_sim.py approve --code "$(log | sed -n 's/.*and enter: \([A-Z0-9-]*\).*/\1/p' | tail -n1)" --account alice
}
# The names are enough: 1090 for aircraft, 162 for ships.
$C down -v >/dev/null 2>&1
echo 00001090 >"$dir/usb/1-1/serial" && echo 00000162 >"$dir/usb/1-2/serial"
$C up -d >/dev/null 2>&1
check "a dongle for each: the ships one is found" logged "Ships come from the RTL-SDR dongle 00000162"
check "a dongle for each: linked" approve_now
check "a dongle for each: aircraft from the other" logged "--device-type rtlsdr --device 00001090" # it stops at once: the dongle is made up
check "a dongle for each: AIS-catcher starts, and can't open the made-up one" logged "ais-catcher stopped"
check "a dongle for each: its sentences are waited for" runs "oceania-feeder ais --udp 30662"
AIS_DEVICE=off AIRCRAFT_SERIAL=/dev/serial/by-id/tl-aero AIS_SERIAL=/dev/ttyACM9 ANTSDR=127.0.0.1:52010 MAP_PORT=0 RID=on $C up -d --force-recreate >/dev/null 2>&1
check "an ANTSDR: listened for, at its address and on the port given" logged "drones: listening on port 52010 (TCP and UDP) for the ANTSDR at 127.0.0.1"
check "MAP_PORT=0: no local map" bash -c "! $H ss -ltnH | grep -q ':8504 '"
check "RID=on without Bluetooth: says so and carries on" logged "RID=on needs this computer's Bluetooth service"
check "serial receivers: both are read, from the computer's /dev" bash -c "$(declare -f running runs); C='$C'; runs 'aircraft --serial /host-dev/serial/by-id/tl-aero --listen 30606' && runs 'ais --serial /host-dev/ttyACM9'"
check "serial receivers: readsb reads the dongle and the serial one" runs "127.0.0.1,30606,beast_in"
check "AIS_DEVICE=off: no ships from the dongle" bash -c "! $C logs 2>&1 | grep -q 'Ships come from'"
AIS_DEVICE=00000162 DEVICE=00000162 $C up -d --force-recreate >/dev/null 2>&1
check "one dongle for both: says it can't" logged "it can only do one of them"
echo 'no name' >"$dir/usb/1-1/serial"
$C up -d --force-recreate >/dev/null 2>&1
check "a dongle for ships and one without a usable serial: says so" logged "has no serial number that can be used"
rm -rf "$dir/usb/1-1"
$C up -d --force-recreate >/dev/null 2>&1
check "the dongle for aircraft unplugged: says so" logged "dongle for aircraft isn't plugged in"
$C down -v >/dev/null 2>&1
SOURCE=serial $C up -d >/dev/null 2>&1
check "SOURCE=serial without a port: says what is missing" logged "SOURCE=serial needs AIRCRAFT_SERIAL"
$C down -v >/dev/null 2>&1
ANTSDR=antsdr.local $C up -d >/dev/null 2>&1
check "a bad ANTSDR: says what it should be" logged "ANTSDR must be the ANTSDR's address"
$C down -v >/dev/null 2>&1
SOURCE="bad source" $C up -d --force-recreate >/dev/null 2>&1
check "a bad SOURCE: says what it should be" logged "SOURCE must be HOST:PORT"
$C down -v >/dev/null 2>&1
docker exec -d tl-docker-host python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30604
$C up -d >/dev/null 2>&1
check "another oceania-feeder here: says so" logged "An oceania-feeder runs on this computer already"
echo "=== docker: $PASS passed, $FAIL failed"
[ "$FAIL" = 0 ]
