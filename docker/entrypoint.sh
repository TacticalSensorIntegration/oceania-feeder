#!/bin/bash
# What the container runs: links oceania-feeder, then keeps its programs running.
# Settings (environment): SOURCE, DEVICE, GAIN, AIRCRAFT_SERIAL, AIS_DEVICE, AIS_SERIAL, AIS_CATCHER, ANTSDR, RID,
# MAP_PORT, SERVER; see compose.yaml.
set -u
BIN=/opt/oceania-feeder/bin ETC=/etc/oceania-feeder
CONFIG=$ETC/feeder.toml CHOICE=$ETC/source
SYS_USB=${TEST_SYS_USB:-/sys/bus/usb/devices} # another folder only in the tests
SOURCE=${SOURCE:-} DEVICE=${DEVICE:-} GAIN=${GAIN:-} SERVER=${SERVER:-}
AIRCRAFT_SERIAL=${AIRCRAFT_SERIAL:-} AIS_DEVICE=${AIS_DEVICE:-} AIS_SERIAL=${AIS_SERIAL:-} AIS_CATCHER=${AIS_CATCHER:-}
ANTSDR=${ANTSDR:-} RID=${RID:-} MAP_PORT=${MAP_PORT:-}
MAP_DATA=/run/oceania-feeder-map             # readsb's aircraft.json for the local map, which oceania-feeder serves
BLUETOOTH=/host-dbus/system_bus_socket       # the computer's Bluetooth service (BlueZ)
HOST_DEV=${TEST_HOST_DEV:-/host-dev} # the computer's /dev, for serial ports only

say() { printf '%s\n' "$*"; }
# Runs a command so that stopping the container doesn't have to wait for it.
run() { "$@" & wait $!; }
value() { sed -n "s/^$1 = \"\{0,1\}\([^\"]*\)\"\{0,1\}\$/\1/p" "$CONFIG" 2>/dev/null | head -n1; }
linked() { [ -n "$(value token)" ] && [ -n "$(value uuid)" ]; }
# shellcheck disable=SC2016 # $1 and $2 are the inner shell's arguments
answers() { timeout 3 bash -c 'exec 3<>"/dev/tcp/$1/$2"' _ "$1" "$2" 2>/dev/null; }

# The serials of the RTL-SDR dongles plugged in, one per line ("-" for none).
dongles() {
  local d s
  for d in "$SYS_USB"/*; do
    [ "$(cat "$d/idVendor" 2>/dev/null)" = 0bda ] || continue
    case $(cat "$d/idProduct" 2>/dev/null) in 2832 | 2838) ;; *) continue ;; esac
    s=$(head -c 200 "$d/serial" 2>/dev/null | tr -d '\0')
    [[ $s =~ ^[A-Za-z0-9_.-]{1,64}$ ]] || s="" # one that can't be asked for by name counts as none
    say "${s:--}"
  done
}

# What a dongle's serial says it is for: 1090 (aircraft), 162 or AIS (ships); a number of its own only.
for_aircraft() { [[ $1 =~ (^|[^0-9])0*1090([^0-9]|$) ]]; }
for_ships() { [[ $1 =~ (^|[^0-9])0*162([^0-9]|$) || ${1,,} == *ais* ]]; }
# The dongles left for aircraft, without the one for ships.
aircraft_dongles() { dongles | grep -vxF -- "${AIS_DEVICE:-none}"; }

# /dev/... of the computer, as this container sees it.
port() { printf '%s' "$HOST_DEV/${1#/dev/}"; }

# Says something once, until it changes.
SAID=""
say_once() { [ "$SAID" = "$*" ] || { SAID="$*"; say "$*"; }; }

# Where the data comes from: SOURCE, else the choice made at the first start. That one is kept, so a
# receiver that starts later than this container never loses its dongle to it.
choose_source() {
  if [ -z "$SOURCE" ] && [ -s "$CHOICE" ]; then SOURCE=$(cat "$CHOICE"); fi
  while [ -z "$SOURCE" ]; do
    if answers 127.0.0.1 30005; then
      SOURCE=127.0.0.1:30005
    elif [ -n "$(aircraft_dongles)" ]; then
      SOURCE=dongle
    elif [ -n "$AIRCRAFT_SERIAL" ]; then
      SOURCE=serial
    else
      say_once "No receiver answers on 127.0.0.1:30005 and no RTL-SDR dongle is plugged in. Plug one in, or set SOURCE (see compose.yaml). Waiting..."
      run sleep 10
      continue
    fi
    say "$SOURCE" >"$CHOICE"
  done
  if [ "$SOURCE" = serial ] && [ -z "$AIRCRAFT_SERIAL" ]; then
    say "SOURCE=serial needs AIRCRAFT_SERIAL, the receiver's port, such as /dev/serial/by-id/usb-..."
    run sleep 60
    exit 1
  fi
  if [ "$SOURCE" != dongle ] && [ "$SOURCE" != serial ] && ! [[ $SOURCE =~ ^[A-Za-z0-9.-]+:[0-9]{1,5}$ ]]; then
    say "SOURCE must be HOST:PORT, such as 127.0.0.1:30005, dongle or serial (got \"$SOURCE\")."
    run sleep 60
    exit 1
  fi
}

# With more than one dongle the right one can't be guessed.
choose_dongle() {
  local d n
  while [ -z "$DEVICE" ] && { [ "$(aircraft_dongles | wc -l)" -gt 1 ] || [ -n "$AIS_DEVICE" ]; }; do
    n=0
    for d in $(aircraft_dongles); do if for_aircraft "$d"; then n=$((n + 1)) DEVICE=$d; fi; done
    [ "$n" = 1 ] || DEVICE=""
    if [ -z "$DEVICE" ] && [ "$(aircraft_dongles | wc -l)" = 1 ]; then DEVICE=$(aircraft_dongles); fi
    if [ "$DEVICE" = - ]; then
      DEVICE=""
      say_once "The dongle for aircraft has no serial number that can be used, so it can't be told from the one for ships. Give it one (rtl_eeprom -s 00001090, from the package rtl-sdr). Waiting..."
      run sleep 10
      continue
    fi
    [ -z "$DEVICE" ] || break
    if [ -z "$(aircraft_dongles)" ]; then
      say_once "The RTL-SDR dongle for aircraft isn't plugged in. Waiting..."
      run sleep 10
      continue
    fi
    say_once "There is more than one RTL-SDR dongle: $(dongles | tr '\n' ' '). Set DEVICE to the serial of the one with the 1090 MHz antenna. Waiting..."
    run sleep 10
  done
}

# The dongle for ships: AIS_DEVICE, or the one labelled for them (162 or AIS in its serial). Not by itself
# where an AIS-catcher of the owner's answers for them already (AIS_CATCHER=on).
choose_ships() {
  local d
  if [ "$AIS_DEVICE" = off ]; then AIS_DEVICE=""; return 0; fi
  if [ -z "$AIS_DEVICE" ] && [ "$AIS_CATCHER" != on ]; then
    for d in $(dongles); do if for_ships "$d" && [ "$d" != "$DEVICE" ]; then AIS_DEVICE=$d; break; fi; done
  fi
  [ -z "$AIS_DEVICE" ] || say "Ships come from the RTL-SDR dongle $AIS_DEVICE. (AIS_DEVICE=off stops this.)"
  if [ -n "$AIS_DEVICE" ] && [ "$AIS_DEVICE" = "$DEVICE" ]; then
    say "DEVICE and AIS_DEVICE are the same dongle: it can only do one of them."
    run sleep 60
    exit 1
  fi
}

# ANTSDR and MAP_PORT, checked before anything starts.
check_settings() {
  if [ -n "$ANTSDR" ] && ! [[ $ANTSDR =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}(:[1-9][0-9]{3,4})?$ ]]; then
    say "ANTSDR must be the ANTSDR's address, such as 192.168.1.10, or address:port (got \"$ANTSDR\")."
    run sleep 60
    exit 1
  fi
  if [ -n "$MAP_PORT" ] && ! [[ $MAP_PORT =~ ^[0-9]{1,5}$ ]]; then
    say "MAP_PORT must be a port number, or 0 for no map (got \"$MAP_PORT\")."
    run sleep 60
    exit 1
  fi
  if [ "$RID" = on ] && [ ! -S "$BLUETOOTH" ]; then
    say "RID=on needs this computer's Bluetooth service (BlueZ), which isn't running. Carrying on without Remote ID."
    RID=""
  fi
}

# The local map's port in feeder.toml: MAP_PORT, or oceania-feeder's own (8504) without it.
set_map_port() {
  sed -i '/^map_port = /d' "$CONFIG"
  [ -z "$MAP_PORT" ] || say "map_port = $MAP_PORT" >>"$CONFIG"
}

# Shows a link and a code until they are approved on the website. A new try waits: the server allows ten an hour.
link_first() {
  until linked; do
    run "$BIN/oceania-feeder" link ${SERVER:+--server "$SERVER"} && linked && break
    say "Not linked yet. Trying again in 10 minutes; for a new code now: docker compose restart"
    run sleep 600
  done
}

# keep <seconds> <name> <command...>: starts it again whenever it stops.
keep() {
  local wait=$1 name=$2
  shift 2
  while :; do
    "$@"
    say "$name stopped (exit code $?). Starting it again in $wait seconds."
    [ "$name" != receiver ] || say "If another program uses the dongle, stop it, or read that program's data with SOURCE."
    sleep "$wait"
  done
}

feed() {
  trap 'trap "" TERM INT; kill 0; wait; exit 0' TERM INT
  say "oceania-feeder $(cat /opt/oceania-feeder/VERSION) in Docker"
  umask 077
  while answers 127.0.0.1 30604; do
    say_once "An oceania-feeder runs on this computer already (port 30604 is in use). Remove one of the two. Waiting..."
    run sleep 10
  done
  check_settings
  choose_ships
  choose_source
  [ "$SOURCE" != dongle ] || choose_dongle
  say "Aircraft data comes from: $SOURCE"
  link_first

  local uuid from=$SOURCE also=() ships=()
  uuid=$(value uuid)
  say "Linked as feeder $uuid."
  set_map_port
  mkdir -p "$MAP_DATA"
  if [ "$SOURCE" = dongle ]; then
    from=127.0.0.1:30005
    keep 10 receiver "$BIN/readsb" --quiet --device-type rtlsdr ${DEVICE:+--device "$DEVICE"} ${GAIN:+--gain "$GAIN"} \
      --net --net-bind-address 127.0.0.1 --net-bo-port 30005 &
  fi
  if [ -n "$AIRCRAFT_SERIAL" ]; then
    keep 10 "serial receiver" "$BIN/oceania-feeder" aircraft --serial "$(port "$AIRCRAFT_SERIAL")" --listen 30606 &
    if [ "$SOURCE" = serial ]; then from=127.0.0.1:30606; else also=(--net-connector "127.0.0.1,30606,beast_in"); fi
  fi
  if [ -n "$AIS_DEVICE" ]; then
    keep 10 ais-catcher "$BIN/ais-catcher" -d "$AIS_DEVICE" -X OFF -q -u 127.0.0.1 30662 &
  fi
  [ -z "$AIS_SERIAL" ] || ships+=(--serial "$(port "$AIS_SERIAL")")
  if [ -n "$AIS_DEVICE" ] || [ "$AIS_CATCHER" = on ]; then ships+=(--udp 30662); fi
  [ ${#ships[@]} = 0 ] || keep 10 ships "$BIN/oceania-feeder" ais "${ships[@]}" &
  if [ -n "$ANTSDR" ]; then
    local port=52002
    [[ $ANTSDR != *:* ]] || port=${ANTSDR##*:}
    keep 10 drones "$BIN/oceania-feeder" drones --antsdr "${ANTSDR%:*}" --port "$port" &
  fi
  [ "$RID" != on ] || DBUS_SYSTEM_BUS_ADDRESS="unix:path=$BLUETOOTH" keep 60 "Remote ID" "$BIN/oceania-feeder" rid &
  keep 5 oceania-feeder "$BIN/oceania-feeder" run &
  keep 5 readsb "$BIN/readsb" --net-only --quiet --net-connector "${from%:*},${from##*:},beast_in" "${also[@]}" \
    --net-connector "127.0.0.1,30604,beast_reduce_plus_out,uuid=$uuid" --net-connector-delay 5 \
    --write-json "$MAP_DATA" --write-json-every 1 &
  # MLAT needs exact times, which a serial receiver doesn't give.
  # The position is a placeholder: the real one is set on the website.
  [ "$SOURCE" = serial ] || keep 5 mlat "$BIN/oceania-feeder" mlat --input "$from" \
    --server 127.0.0.1:30647 --user "$uuid" --uuid "$uuid" --lat 90 --lon 0 --alt 0 &
  wait
}

feed
