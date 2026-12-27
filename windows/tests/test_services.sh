#!/usr/bin/env bash
# The feeder's two services, really registered and running under Wine (no driver, no dongle): installed, given
# settings and a position, linked, stopped, crashed, installed again and uninstalled.
# Checks that an unlinked PC feeds the server named in feeder.ini, that a link moves the feeder onto oceania-feeder, that
# nothing is left behind when a service stops or crashes, that installing again keeps the settings and the link, and
# that uninstall removes both services.
# Nothing here talks to a real server: the LAN host is 127.0.0.1, and oceania-feeder has no token.
# Wine's service processes get no %ProgramData% by themselves (Windows' do), so the test puts it in the system
# environment of its throwaway prefix. Not covered: real file permissions, service accounts.
. "$(dirname "$0")/lib.sh"
OUT_DIR=${OUT:-/out}
SETUP=$OUT_DIR/FeederSetup.exe
T=$(mktemp -d)
SILENT="/VERYSILENT /SUPPRESSMSGBOXES /NORESTART"
closed_acls "$T/aclok"   # the last install below goes without them
LUUID=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee
export WINEPREFIX=$T/prefix
APP="$WINEPREFIX/drive_c/Program Files/Oceania Feeder"; DATA="$WINEPREFIX/drive_c/ProgramData/Oceania Feeder"; INI="$DATA/feeder.ini"
trap 'wineserver -k 2>/dev/null' EXIT

services() { "$WINE" reg query 'HKLM\System\CurrentControlSet\Services' 2>/dev/null | tr -d '\r' | sed -n 's/.*\\\(OceaniaFeeder[A-Za-z]*\)$/\1/p' | sort | tr '\n' ' '; }
# Command lines of this prefix's Windows processes (Wine's are ordinary processes here).
procs() { for f in /proc/[0-9]*/cmdline; do tr '\0' ' ' < "$f" 2>/dev/null; echo; done | grep -a '^"\?[A-Za-z]:\\' | grep -a -- "$1"; }
MLAT='oceania-feeder.exe"\? mlat'   # the MLAT part's command line
show() { "$WINE" "$APP/oceania-feeder.exe" service feeder --show 2>&1 | tr -d '\r' | sed -n "s/^$1: //p" | grep -v '^note: '; }   # show <part>: what the service would run for it

if [ ! -f "$SETUP" ]; then no "FeederSetup.exe exists" "$SETUP not found"; finish; exit 1; fi

"$WINE" reg add 'HKLM\System\CurrentControlSet\Control\Session Manager\Environment' /v ProgramData /t REG_SZ /d 'C:\ProgramData' /f >/dev/null 2>&1
wineserver -w

# ---- install
ACL="/ACLTEST=$(winpath "$T/aclok")"
"$WINE" "$SETUP" $SILENT "$ACL" "/LOG=$(winpath "$T/install.log")" >/dev/null 2>&1; rc=$?
[ "$rc" = 0 ] && [ "$(services)" = "OceaniaFeeder OceaniaFeederHelper " ] && ok "the install registers the two services" || no "the install registers the two services" "rc=$rc $(services)"
image() { "$WINE" reg query "HKLM\\System\\CurrentControlSet\\Services\\$1" /v ImagePath 2>/dev/null | tr -d '\r' | sed -n 's/.*REG_[A-Z_]*SZ *//p'; }
[ "$(image OceaniaFeederHelper)" = '"C:\Program Files\Oceania Feeder\oceania-feeder.exe" service helper' ] && [ "$(image OceaniaFeeder)" = '"C:\Program Files\Oceania Feeder\oceania-feeder.exe" service feeder' ] \
  && ok "both services are oceania-feeder.exe itself, its path quoted" || no "both services are oceania-feeder.exe itself, its path quoted" "$(image OceaniaFeederHelper) $(image OceaniaFeeder)"
grep -q 'sc.exe create OceaniaFeederHelper .* start= auto DisplayName= "Oceania Feeder Helper" -> 0' <(tr -d '\r' < "$T/install.log") && grep -q 'sc.exe create OceaniaFeeder .* start= auto DisplayName= "Oceania Feeder" obj= "NT AUTHORITY\\LocalService"' <(tr -d '\r' < "$T/install.log") \
  && ok "the helper service is LocalSystem, the feeder service LocalService" || no "the helper service is LocalSystem, the feeder service LocalService" "$(grep 'sc.exe create' "$T/install.log")"
! grep -qi 'taskkill' <(tr -d '\r' < "$T/install.log") && ok "the install kills nothing by name" || no "the install kills nothing by name" "$(grep -i taskkill "$T/install.log")"
[ "$(tr -d '\r' < "$DATA/helper/helper.toml" 2>/dev/null)" = 'server = "feed.oceania.watch"' ] && ok "helper.toml is created with the default server" || no "helper.toml is created with the default server" "$(cat "$DATA/helper/helper.toml" 2>&1)"

# ---- settings for a server of the owner's own, and a position: the services see them by themselves
uuid1=$(ini_get "$INI" uuid)
printf '[feeder]\r\nhost=127.0.0.1\r\nport=39004\r\nuuid=%s\r\ngain=38.6\r\nmlat=1\r\n' "$uuid1" > "$INI"
printf '[position]\r\nlat=-33.857\r\nlon=151.215\r\nalt=602.5\r\nalt_amsl=583\r\nagl=5\r\n' > "$DATA/position.ini"
ini_sum=$(sha256sum < "$INI"); pos_sum=$(sha256sum < "$DATA/position.ini")
[[ "$(show feeder)" == *"--gain 38.6 "*"127.0.0.1,39004,beast_reduce_plus_out,uuid=$uuid1 --lat -33.857"* ]] \
  && ok "not linked: readsb feeds the server in feeder.ini, with the saved gain and position" || no "not linked: readsb feeds the server in feeder.ini, with the saved gain and position" "$(show feeder)"

# The services are running: oceania-feeder wrote link.ini, MLAT runs to the LAN server.
wait_for 80 test -f "$DATA/state/link.ini"
[ "$(tr -d '\r' < "$DATA/state/link.ini" 2>/dev/null)" = "linked=0" ] && [ -f "$DATA/helper/state/status.json" ] && [ ! -e "$DATA/state/status.json" ] \
  && ok "the helper service runs: link.ini (not linked) is published, status.json stays in the closed folder" || no "the helper service runs: link.ini (not linked) is published, status.json stays in the closed folder" "$(ls -R "$DATA/helper" "$DATA/state" 2>&1; tail -5 "$DATA/logs/helper_rCURRENT.log")"
wait_for 60 procs "$MLAT"
m=$(procs "$MLAT" | head -1)
[[ "$m" == *"--server 127.0.0.1:40147 --lat -33.857 --lon 151.215 --alt 602.5 --user feeder-${uuid1:0:8} --uuid $uuid1"* ]] \
  && ok "not linked: MLAT runs to the server in feeder.ini, with the saved position" || no "not linked: MLAT runs to the server in feeder.ini, with the saved position" "$m"

# ---- the PC becomes linked (link.ini changes, as oceania-feeder writes it): the feeder service moves onto oceania-feeder
starts() { grep -ac "starting: .*$MLAT" "$DATA/logs/mlat_rCURRENT.log"; }
starts0=$(starts)
printf 'linked=1\r\nuuid=%s\r\n' $LUUID > "$DATA/state/link.ini"
wait_for 60 procs "--server 127.0.0.1:30147"
m=$(procs "$MLAT" | head -1)
[[ "$m" == *"--server 127.0.0.1:30147 --lat 90 --lon 0 --alt 0 --user $LUUID --uuid $LUUID"* ]] && [ "$(procs "$MLAT" | wc -l)" = 1 ] && [ "$(starts)" = "$((starts0+1))" ] \
  && ok "linked: MLAT is started again once, onto oceania-feeder, with the link's UUID and no local position" || no "linked: MLAT is started again once, onto oceania-feeder, with the link's UUID and no local position" "starts $starts0 -> $(starts); $(procs "$MLAT")"
[[ "$(show feeder)" == *"--net-connector 127.0.0.1,30104,beast_reduce_plus_out,uuid=$LUUID --net-connector-delay 5 --lat -33.857"* ]] && grep -aq "starting: .*127.0.0.1,30104,beast_reduce_plus_out,uuid=$LUUID" "$DATA/logs/feeder_rCURRENT.log" \
  && ok "linked: readsb is started again onto oceania-feeder" || no "linked: readsb is started again onto oceania-feeder" "$(show feeder); $(tail -5 "$DATA/logs/feeder_rCURRENT.log")"
# No server here answers it, so its log can't say "connected": the connection itself is looked at (75C3 is 30147).
reached() { grep -q ' 0100007F:75C3 01 ' /proc/net/tcp; }
wait_for 40 reached
reached && ok "linked: MLAT reaches oceania-feeder's MLAT port" || no "linked: MLAT reaches oceania-feeder's MLAT port" "$(tail -3 "$DATA/logs/mlat_rCURRENT.log")"

# ---- the tray saves settings: no service is restarted by anyone, the feeder service sees them
printf 'mlat=0\r\n' >> "$INI"
wait_for 20 grep -aq "MLAT is turned off" "$DATA/logs/mlat_rCURRENT.log"; sleep 1
[ -z "$(procs "$MLAT")" ] && ok "MLAT turned off in feeder.ini ends its program" || no "MLAT turned off in feeder.ini ends its program" "$(procs "$MLAT")"
printf '[feeder]\r\nhost=127.0.0.1\r\nport=39004\r\nuuid=%s\r\ngain=38.6\r\nmlat=1\r\n' "$uuid1" > "$INI"
wait_for 40 procs "$MLAT"
[ -n "$(procs "$MLAT")" ] && [ "$(sha256sum < "$INI")" = "$ini_sum" ] && ok "and turned on again starts it" || no "and turned on again starts it" "$(tail -5 "$DATA/logs/mlat_rCURRENT.log")"

# ---- stopping, starting, crashing
"$WINE" net stop OceaniaFeeder >/dev/null 2>&1; rc=$?
[ "$rc" = 0 ] && [ -z "$(procs "readsb.exe\|$MLAT\|service feeder")" ] && [ -n "$(procs "service helper")" ] && ok "stopping the feeder service ends its programs, not the helper's" || no "stopping the feeder service ends its programs, not the helper's" "rc=$rc $(procs "readsb.exe\|$MLAT\|oceania-feeder.exe")"
"$WINE" net start OceaniaFeeder >/dev/null 2>&1
wait_for 60 procs "$MLAT"
crashed=""
for f in /proc/[0-9]*/cmdline; do
  if tr '\0' ' ' < "$f" 2>/dev/null | grep -aq 'oceania-feeder.exe"* service feeder'; then crashed=$(basename "$(dirname "$f")"); kill -9 "$crashed"; fi
done
for _ in $(seq 20); do [ -z "$(procs "$MLAT")" ] && break; sleep 0.5; done
[ -n "$crashed" ] && [ -z "$(procs "readsb.exe\|$MLAT")" ] && ok "a crash of the feeder service leaves no program behind" || no "a crash of the feeder service leaves no program behind" "crashed=$crashed $(procs "readsb.exe\|$MLAT")"

# ---- reinstalling over a linked PC keeps the link
# The link itself is the token in helper.toml, which must come through untouched. (link.ini is not looked at here:
# this test's oceania-feeder has no token, so once the reinstall restarts it, it says linked=0, as it should.)
toml_sum=$(sha256sum < "$DATA/helper/helper.toml")
# Another signed-in user's icon, which setup can't close (another port: another name for it).
FEEDER_MAP_PORT=8599 "$WINE" "$APP/OceaniaFeederTray.exe" --tray >/dev/null 2>&1 &
wait_for 40 procs "OceaniaFeederTray.exe\"\? --tray"; sleep 2; icons=$(procs "OceaniaFeederTray.exe\"\? --tray" | wc -l)
"$WINE" "$SETUP" $SILENT "$ACL" "/LOG=$(winpath "$T/again.log")" >/dev/null 2>&1; rc=$?
[ "$icons" -ge 1 ] && [ "$rc" = 0 ] && [ -f "$APP/OceaniaFeederTray.exe" ] && ! grep -aq 'could not be renamed' "$T/again.log" && ok "another user's running icon doesn't stop the setup" || no "another user's running icon doesn't stop the setup" "icons=$icons rc=$rc $(ls "$APP"; grep -a 'tray:' "$T/again.log")"
echo "       $(tr -d '\r' < "$T/again.log" | grep -a 'tray:' | tail -1)"
for f in /proc/[0-9]*/cmdline; do if tr '\0' ' ' < "$f" 2>/dev/null | grep -aq 'OceaniaFeederTray.exe"\? --tray'; then kill "$(basename "$(dirname "$f")")"; fi; done
[ "$(services)" = "OceaniaFeeder OceaniaFeederHelper " ] && [ "$(sha256sum < "$DATA/helper/helper.toml")" = "$toml_sum" ] && [ "$(sha256sum < "$INI")" = "$ini_sum" ] \
  && ok "installing it again keeps the two services, the settings and the link (helper.toml)" || no "installing it again keeps the two services, the settings and the link (helper.toml)" "$(services) $(cat "$DATA/helper/helper.toml")"

# ---- uninstall
"$WINE" "$(winpath "$APP/unins000.exe")" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART "/LOG=$(winpath "$T/uninstall.log")" >/dev/null 2>&1; rc=$?
wait_for 20 test ! -e "$APP/oceania-feeder.exe"
[ "$rc" = 0 ] && [ -z "$(services)" ] && ok "uninstall removes both services" || no "uninstall removes both services" "rc=$rc left: $(services)"
U=$(tr -d '\r' < "$T/uninstall.log" 2>/dev/null)
grep -q "sc.exe delete OceaniaFeederHelper -> 0" <<<"$U" && grep -q "sc.exe delete OceaniaFeeder -> 0" <<<"$U" && ok "each service is stopped and deleted by the uninstaller" || no "each service is stopped and deleted by the uninstaller" "$(grep 'sc.exe' <<<"$U")"
[ ! -e "$APP/oceania-feeder.exe" ] && [ ! -e "$APP/readsb.exe" ] && [ ! -e "$APP/tray" ] && ok "uninstall removes the program files" || no "uninstall removes the program files" "$(ls "$APP" 2>&1)"
[ -z "$(procs "oceania-feeder.exe\|readsb.exe\|$MLAT")" ] && ok "nothing of the feeder is left running" || no "nothing of the feeder is left running" "$(procs "oceania-feeder.exe\|readsb.exe\|$MLAT")"
[ "$(sha256sum < "$INI")" = "$ini_sum" ] && [ "$(sha256sum < "$DATA/position.ini")" = "$pos_sum" ] && [ -f "$DATA/helper/helper.toml" ] && [ -f "$DATA/state/link.ini" ] \
  && ok "uninstall leaves the settings, the position and the account link" || no "uninstall leaves the settings, the position and the account link" "$(ls -R "$DATA" 2>&1 | head -20)"

# ---- an install that can't read the folders' permissions back (plain Wine: its icacls writes nothing) must leave
# the helper service out and say why, and still install the one that doesn't use the token.
"$WINE" "$SETUP" $SILENT "/LOG=$(winpath "$T/closed.log")" >/dev/null 2>&1
[ "$(services)" = "OceaniaFeeder " ] && grep -q "NOT as expected: nothing could be read back" <(tr -d '\r' < "$T/closed.log") \
  && ok "when the token's folder can't be shown to be closed, the helper service is not installed" || no "when the token's folder can't be shown to be closed, the helper service is not installed" "$(services) $(grep -i 'permissions\|aside' "$T/closed.log")"

finish
