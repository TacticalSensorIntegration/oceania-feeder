#!/usr/bin/env bash
# OceaniaFeederTray.exe (the icon near the clock and its pages) and serial receivers, on an installed feeder under Wine: a
# made-up Aerobits is COM7 and a made-up dAISy COM5 (serial_sim.py). They are set up through the Settings page's own
# requests, and an aircraft must come out on the map.
# The pages' rules and the icon's words are tested in feeder/tests/tray.rs. Not covered, for a real PC: how the
# icon, menu and messages look, Windows' question when saving, USB (which receiver is plugged in), real COM drivers.
. "$(dirname "$0")/lib.sh"
SETUP=${OUT:-/out}/FeederSetup.exe
T=$(mktemp -d)
export WINEPREFIX=$T/prefix
APP="$WINEPREFIX/drive_c/Program Files/Oceania Feeder"; DATA="$WINEPREFIX/drive_c/ProgramData/Oceania Feeder"; INI="$DATA/feeder.ini"
trap 'wineserver -k 2>/dev/null; kill $SIM 2>/dev/null' EXIT
MP=8504
if [ ! -f "$SETUP" ]; then no "FeederSetup.exe exists" "$SETUP not found"; finish; exit 1; fi

trays() { for f in /proc/[0-9]*/cmdline; do tr '\0' ' ' < "$f" 2>/dev/null; echo; done | grep -ac '^"\?[A-Za-z]:\\.*OceaniaFeederTray\.exe'; }
no_tray() { [ "$(trays)" = 0 ]; }
state() { "$WINE" sc query "$1" 2>/dev/null | tr -d '\r' | sed -n 's/.*STATE *: *[0-9]* *//p' | tr -d ' '; }
running() { [ "$(state "$1")" = RUNNING ]; }
api() { local p=$1; shift; curl -s -m 100 -H 'X-Feeder: 1' "http://127.0.0.1:$MP/api/$p" "$@"; }
log() { cat "$DATA/logs/$1_rCURRENT.log" 2>/dev/null; }
j() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)" 2>/dev/null; }

# ---- install, with the serial receivers plugged in
mkdir "$T/sim"
python3 "$HERE/../../sim/serial_sim.py" "$T/sim" & SIM=$!
wait_for 20 test -e "$T/sim/daisy"
"$WINE" reg add 'HKLM\System\CurrentControlSet\Control\Session Manager\Environment' /v ProgramData /t REG_SZ /d 'C:\ProgramData' /f >/dev/null 2>&1
wineserver -w
ln -sf "$(readlink "$T/sim/aerobits")" "$WINEPREFIX/dosdevices/com7"
ln -sf "$(readlink "$T/sim/daisy")" "$WINEPREFIX/dosdevices/com5"
# Wine lists only its own COM ports; Windows' drivers put theirs here
"$WINE" reg add 'HKLM\HARDWARE\DEVICEMAP\SERIALCOMM' /v '\Device\Sim5' /t REG_SZ /d COM5 /f >/dev/null 2>&1
"$WINE" reg add 'HKLM\HARDWARE\DEVICEMAP\SERIALCOMM' /v '\Device\Sim7' /t REG_SZ /d COM7 /f >/dev/null 2>&1
closed_acls "$T/aclok"
ACL="/ACLTEST=$(winpath "$T/aclok")"
"$WINE" "$SETUP" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART "$ACL" >/dev/null 2>&1
wait_for 60 running OceaniaFeeder; wait_for 60 running OceaniaFeederHelper
running OceaniaFeeder && running OceaniaFeederHelper && [ -f "$APP/OceaniaFeederTray.exe" ] && ok "installed, both services run" || no "installed, both services run" "$(state OceaniaFeeder) $(state OceaniaFeederHelper) $(ls "$APP")"

# ---- what is on a COM port
check() { "$WINE" "$APP/oceania-feeder.exe" serial-check --serial "$1" 2>/dev/null | tr -d '\r'; }
a=$(check COM7) d=$(check COM5)
[[ "$a" == *aerobits* ]] && ok "an Aerobits as new is recognised on COM7" || no "an Aerobits as new is recognised on COM7" "$a"
[[ "$d" == *ais* ]] && ok "a dAISy is recognised as an AIS receiver on COM5" || no "a dAISy is recognised as an AIS receiver on COM5" "$d"

# ---- the tray program serves its pages
"$WINE" "$APP/OceaniaFeederTray.exe" --tray >/dev/null 2>&1 &
wait_for 60 curl -s -o /dev/null "http://127.0.0.1:$MP/setup/"
curl -s "http://127.0.0.1:$MP/" | grep -q tar1090 && curl -s "http://127.0.0.1:$MP/setup/" | grep -q 'id="tab-settings"' && curl -s "http://127.0.0.1:$MP/network/" | grep -q '<h1>Network' \
  && ok "the map, the setup page and the network map are served" || no "the map, the setup page and the network map are served" "$(curl -sI "http://127.0.0.1:$MP/")"
[ "$(api link | j 'd["state"]')" = unlinked ] && ok "the Account page reaches oceania-feeder" || no "the Account page reaches oceania-feeder" "$(api link)"
"$WINE" "$APP/OceaniaFeederTray.exe" --tray >/dev/null 2>&1
[ "$(trays)" = 1 ] && ok "a second start ends at once: one icon" || no "a second start ends at once: one icon" "$(trays)"
grep -qi '^' <(api settings) && api settings | j '[p["name"] for p in d["ports"]]' | grep -q COM7 && ok "Settings lists the COM ports" || no "Settings lists the COM ports" "$(api settings)"

# ---- both serial receivers set in Settings
SET='{"gain":"auto","mlat":false,"dongle":"","port":"30004","ais_baud":"38400","receiver":"serial","aircraft_port":"COM7","ais_port":"COM5"}'
r=$(api settings -d "$SET")
grep -q '^aircraft_port=COM7' "$INI" && grep -q '^ais_port=COM5' "$INI" && grep -q '^receiver=serial' "$INI" && grep -q '^uuid=[0-9a-f-]\{36\}' "$INI" \
  && ok "saving writes feeder.ini and keeps the receiver ID" || no "saving writes feeder.ini and keeps the receiver ID" "$r $(cat "$INI")"
heard() { python3 - "$DATA/run/aircraft.json" <<'PY'
import json, sys
d = {a['hex']: a for a in json.load(open(sys.argv[1]))['aircraft']}
sys.exit(not (d['4840d6'].get('flight', '').strip() == 'KLM1023' and abs(d['40621d']['lat'] - 52.26) < 0.02))
PY
}
wait_for 120 heard
heard && ok "the Aerobits' aircraft reach readsb, with name and position" || no "the Aerobits' aircraft reach readsb, with name and position" "$(log aircraft | tail -5) $(log feeder | tail -5) $(cat "$DATA/run/aircraft.json" 2>&1 | head -c 400)"
grep -q 'aerobits: AT+BAUDRATE=1' "$T/sim/sim.log" && log aircraft | grep -aq 'reading COM7 at 921600 baud' && ok "the Aerobits was set to raw messages at 921600 baud" || no "the Aerobits was set to raw messages at 921600 baud" "$(cat "$T/sim/sim.log") $(log aircraft | tail -5)"
curl -s "http://127.0.0.1:$MP/data/aircraft.json" | grep -q 4840d6 && ok "and are on the map" || no "and are on the map" "$(curl -s "http://127.0.0.1:$MP/data/aircraft.json" | head -c 300)"
wait_for 20 eval '[ "$(api config | j "d[\"dongle\"]")" = ok ]'
[ "$(api config | j 'd["dongle"]')" = ok ] && ok "no RTL-SDR is missed while the serial receiver works" || no "no RTL-SDR is missed while the serial receiver works" "$(api config)"

# ---- the dAISy: only once linked, as the token is needed (this one is made up, and its server is this PC)
"$WINE" net stop OceaniaFeederHelper >/dev/null 2>&1
printf 'server = "127.0.0.1"\r\ntoken = "%s"\r\nuuid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"\r\n' adsbfeed_$(printf 'A%.0s' $(seq 40)) > "$DATA/helper/helper.toml"
"$WINE" net start OceaniaFeederHelper >/dev/null 2>&1
sending() { log ais | grep -aq 'the receiver is sending AIS sentences'; }
wait_for 60 sending
sending && ok "the dAISy's ships are read by the helper service" || no "the dAISy's ships are read by the helper service" "$(log ais | tail -5) $(log helper | tail -5)"
n=$(log ais | grep -ac 'reading COM5')
r=$(api ais-test -d '{"port":"COM5","baud":"38400"}')
[ "$(j 'd["version"]' <<<"$r")" = '--- dAISy v5.17 ---' ] && [ "$(sed -n 's/^daisy: //p' "$T/sim/sim.log" | tr '\n' ' ')" = 'menu ask test menu receive ' ] \
  && ok "Test the dAISy: its test message arrives, and it receives again" || no "Test the dAISy: its test message arrives, and it receives again" "$r $(cat "$T/sim/sim.log")"
again() { [ "$(log ais | grep -ac 'reading COM5')" -gt "$n" ]; }
wait_for 40 again
running OceaniaFeederHelper && again && ok "the helper service reads the dAISy again after the test" || no "the helper service reads the dAISy again after the test" "$(state OceaniaFeederHelper) $(log ais | tail -5)"

# ---- an ANTSDR (this PC plays it) set in Settings, on a port of the owner's choice
ANT='"antsdr":"127.0.0.1","antsdr_port":"52010"'
tested() { api antsdr-test -d "{$ANT}" | j 'd["says"]'; }
[[ "$(tested)" == *"Something answers at 127.0.0.1. Save, then test again"* ]] && ok "the test finds the address before it is saved" || no "the test finds the address before it is saved" "$(tested)"
r=$(api settings -d "${SET%\}},$ANT}")
listening() { log drones | grep -aq 'listening on port 52010 (TCP and UDP) for the ANTSDR at 127.0.0.1'; }
wait_for 60 listening
grep -q '^antsdr=127.0.0.1' "$INI" && grep -q '^antsdr_port=52010' "$INI" && listening && ok "with an ANTSDR set, the helper service listens for it on that port" || no "with an ANTSDR set, the helper service listens for it on that port" "$r $(cat "$INI") $(log drones | tail -5)"
antsdr() { api settings | j 'd["antsdr"]["says"]'; }
[[ "$(antsdr)" == *"not connected"* ]] && [[ "$(tested)" == *"has not connected to this PC"*"tcp_serverport to 52010"* ]] && ok "the page and the test say it isn't connected yet, and what to set in it" || no "the page and the test say it isn't connected yet, and what to set in it" "$(antsdr) / $(tested)"
exec 7<>/dev/tcp/127.0.0.1/52010; printf 'dji_O,3,5756.5,-71,DJI Mini 4 Pro(97),SIM0000000000001,151.2,-33.8,151.2,-33.86,151.2,-33.86,9|90,0|0|0;\n' >&7
connected() { [[ "$(antsdr)" == *"is connected"* ]] && [[ "$(tested)" == *"is connected"* ]]; }
wait_for 20 connected
connected && ok "and that it is, once it connects" || no "and that it is, once it connects" "$(antsdr) / $(tested) $(log drones | tail -5)"
exec 7>&-
r=$(api settings -d "$SET")
stopped() { ! grep -q '^antsdr' "$INI" && ! (exec 8<>/dev/tcp/127.0.0.1/52010) 2>/dev/null; }
wait_for 40 stopped
stopped && ok "emptying the address stops listening" || no "emptying the address stops listening" "$r $(cat "$INI") $(log drones | tail -5)"

# ---- an installer closes the tray, and starts nothing it shouldn't
"$WINE" "$SETUP" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART "$ACL" "/LOG=$(winpath "$T/again.log")" >/dev/null 2>&1
wait_for 20 no_tray
no_tray && ok "installing again asks the tray to close, and it does" || no "installing again asks the tray to close, and it does" "$(trays) $(grep -i tray "$T/again.log")"
grep -q '^aircraft_port=COM7' "$INI" && ok "and the settings stay" || no "and the settings stay" "$(cat "$INI")"
finish
