#!/usr/bin/env bash
# Tests FeederSetup.exe under Wine. The services are test_services.sh's, so every install here uses /NOSERVICE
# (the USB driver has its own installer: test_driver_installer.sh).
. "$(dirname "$0")/lib.sh"
OUT_DIR=${OUT:-/out}
SETUP=$OUT_DIR/FeederSetup.exe
T=$(mktemp -d)
closed_acls "$T/aclok"
SILENT="/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOSERVICE /ACLTEST=$(winpath "$T/aclok")"
UUID_RE='^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'

new_prefix() { export WINEPREFIX=$T/$1/prefix; mkdir -p "$T/$1"; APP="$WINEPREFIX/drive_c/Program Files/Oceania Feeder"; DATA="$WINEPREFIX/drive_c/ProgramData/Oceania Feeder"; INI="$DATA/feeder.ini"; }

# StopTray must not start PowerShell: an installer that lists processes and force-kills one is what Defender's
# behaviour model flags (Trojan:Win32/Bearfoos.B!ml). It signals the tray's quit event and waits for its mutex instead.
ISS=${ISS:-$(dirname "$0")/../installer/feeder.iss}
TRAY=${TRAY:-$(dirname "$0")/../../feeder/src/tray_main.rs}
STOP=$(sed -n '/^procedure StopTray;/,/^end;/p' "$ISS")
if [ -n "$STOP" ] && ! grep -qi 'powershell\|Stop-Process\|taskkill' <<<"$STOP" \
   && grep -q "SetEvent" <<<"$STOP" && grep -qF 'Local\OceaniaFeederTray-Quit' <<<"$STOP" && grep -q "CheckForMutexes" <<<"$STOP"; then
  ok "StopTray asks the tray to quit through its event, without PowerShell"
else
  no "StopTray asks the tray to quit through its event, without PowerShell" "$STOP"
fi
grep -qF '"{name}-Quit"' "$TRAY" && grep -qF '"Local\\OceaniaFeederTray"' "$TRAY" \
  && ok "tray listens for the quit event and holds the single-instance mutex" \
  || no "tray listens for the quit event and holds the single-instance mutex"

if [ ! -f "$SETUP" ]; then no "FeederSetup.exe exists" "$SETUP not found"; finish; exit 1; fi

new_prefix default
"$WINE" "$SETUP" $SILENT "/LOG=$(winpath "$T/default.log")" >/dev/null 2>&1; rc=$?
[ "$rc" = 0 ] && ok "silent install exits 0" || no "silent install exits 0" "rc=$rc"

missing=""
for f in readsb.exe ais-catcher.exe oceania-feeder.exe OceaniaFeederTray.exe; do [ -f "$APP/$f" ] || missing="$missing $f"; done
[ -z "$missing" ] && ok "program files are installed" || no "program files are installed" "missing:$missing"
[ -z "$(find "$APP" -iname '*.cmd' -o -iname '*.bat' -o -iname '*.ps1' -o -iname 'shawl*')" ] && ! grep -v '^;' "$ISS" | grep -qi 'powershell.exe' && ok "no script or service wrapper is installed" || no "no script or service wrapper is installed" "$(find "$APP" -iname '*.cmd' -o -iname 'shawl*')"

# Nothing for the USB driver is in this installer: no tool, no script, no licence of it, no step, no certificate.
NOTES=$(grep -v '^;\|^ *{' "$ISS")
[ ! -e "$APP/wdi-simple.exe" ] && [ ! -e "$APP/install-driver.cmd" ] && [ -z "$(ls "$APP/licenses" | grep -i wdi)" ] && [ -z "$(find "$APP" -iname '*wdi*' -o -iname '*winusb*' -o -iname '*.cer' -o -iname '*.inf' | head -3)" ] \
  && ! tr -d '\r' < "$T/default.log" | grep -qi 'install-driver\|wdi-simple\|certutil' \
  && ! grep -qi 'InstallDriver\|NODRIVER\|certutil\|stealth\|wdi\|install-driver' <<<"$NOTES" \
  && ok "the feeder's installer contains and runs nothing for the USB driver" || no "the feeder's installer contains and runs nothing for the USB driver" "$(ls "$APP" "$APP/licenses"; grep -ni 'wdi\|driver' <<<"$NOTES")"

[ ! -e "$APP/mlat" ] && [ -z "$(find "$APP" -iname 'python*')" ] && ok "no Python is installed" || no "no Python is installed" "$(ls "$APP")"

missing=""; for f in readsb-LICENSE librtlsdr-COPYING libusb-COPYING zlib-LICENSE zstd-LICENSE tar1090-LICENSE oceania-feeder-THIRD-PARTY aircraft-data SOURCES; do
  [ -s "$APP/licenses/$f.txt" ] || missing="$missing $f"; done
[ -z "$missing" ] && ! grep -qE '/tree/v?(,|$)' "$APP/licenses/SOURCES.txt" && ok "every bundled program's licence and source is installed" || no "every bundled program's licence and source is installed" "missing:$missing"
grep -qx 'MapType_tar1090 = "osm";' "$APP/tray/map/config.js" && grep -q 'visible: false' "$APP/tray/map/config.js" \
  && ok "the local map starts with the street map, other backgrounds hidden" || no "the local map starts with the street map, other backgrounds hidden"
missing=""; for f in tray/setup/index.html tray/setup/account.js tray/setup/settings.js tray/network/index.html tray/network/network.js tray/network/network.css tray/map/index.html tray/map/script.js tray/map/db2/icao_aircraft_types2.js; do [ -f "$APP/$f" ] || missing="$missing $f"; done
[ -z "$missing" ] && ok "tray app and map page are installed" || no "tray app and map page are installed" "missing:$missing"
python3 "$HERE/check_aircraft.py" "$APP/tray/map/db2" && ok "the map can look up every aircraft of the list" || no "the map can look up every aircraft of the list"
grep -q "^Third-party software in oceania-feeder (builds for x86_64-pc-windows-gnu)" "$APP/licenses/oceania-feeder-THIRD-PARTY.txt" 2>/dev/null && grep -q "^rustls " "$APP/licenses/oceania-feeder-THIRD-PARTY.txt" \
  && ok "the licences of oceania-feeder's crates are installed" || no "the licences of oceania-feeder's crates are installed" "$(head -3 "$APP/licenses/oceania-feeder-THIRD-PARTY.txt" 2>&1)"
VER=$("$WINE" reg query 'HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\{42F93DE8-1F58-4C10-B0B2-83E77C22D9F8}_is1' /v DisplayVersion /reg:64 2>/dev/null | tr -d '\r' | sed -n 's/.*REG_SZ *//p')
[ "$VER" = 0.1.0-alpha ] && ok "the installed version is 0.1.0-alpha" || no "the installed version is 0.1.0-alpha" "$VER"

[ -f "$DATA/position.ini" ] && tr -d '\r' < "$DATA/position.ini" | grep -qx '\[position\]' \
  && ok "position.ini is created for the tray to write" || no "position.ini is created for the tray to write" "$(ls "$DATA" 2>&1)"
# Saving the position must not need an admin prompt: logged-in users (IU) may write position.ini; and they may start and
# stop the two services (RP = start, WP = stop). Checked in the script because Wine keeps no such permissions.
grep -q 'sdset' "$ISS" && grep -q '(A;;CCLCSWRPWPLOCRRC;;;IU)' "$ISS" \
  && ok "services let interactive users start and stop them" || no "services let interactive users start and stop them"
grep -q "position.ini\" /grant \*S-1-5-4:M" "$ISS" \
  && ok "interactive users may modify position.ini only" || no "interactive users may modify position.ini only" "$(grep -n 'position.ini' "$ISS")"

# ---- oceania-feeder: its two folders and their permissions
OUTV=$("$WINE" "$APP/oceania-feeder.exe" --version 2>/dev/null | tr -d '\r')
[[ "$OUTV" == "oceania-feeder "[0-9]* ]] && ok "installed oceania-feeder runs" || no "installed oceania-feeder runs" "$OUTV"
[ -d "$DATA/helper/state" ] && [ -d "$DATA/state" ] && ok "the helper and state folders are created by the installer" || no "the helper and state folders are created by the installer" "$(ls -R "$DATA" 2>&1 | head -20)"
[ "$(tr -d '\r' < "$DATA/helper/helper.toml" 2>/dev/null)" = 'server = "feed.oceania.watch"' ] \
  && ok "helper.toml names the default server and nothing else" || no "helper.toml names the default server and nothing else" "$(cat "$DATA/helper/helper.toml" 2>&1)"
[ ! -e "$DATA/state/link.ini" ] && [ ! -e "$DATA/link.ini" ] && ok "a fresh install is not linked" || no "a fresh install is not linked"
# Wine has no file permissions, so what the installer asks icacls to do is checked as it logged it (Wine's icacls is
# a stub that accepts anything), and what it reads back comes from the files /ACLTEST names. What icacls does on NTFS,
# and what it really writes with /save, needs a real PC.
LOGTXT=$(tr -d '\r' < "$T/default.log" 2>/dev/null)
H='\\Oceania Feeder\\helper"'; S='\\Oceania Feeder\\state"'
grep -q "icacls.exe .*$H /setowner \*S-1-5-32-544 /T /L /Q" <<<"$LOGTXT" && grep -q "icacls.exe .*$S /setowner \*S-1-5-32-544 /T /L /Q" <<<"$LOGTXT" \
  && ok "both folders and everything in them are given to Administrators as owner" || no "both folders and everything in them are given to Administrators as owner" "$(grep icacls <<<"$LOGTXT")"
grep -q "icacls.exe .*$H /inheritance:r /grant:r \*S-1-5-18:(OI)(CI)F \*S-1-5-32-544:(OI)(CI)F /Q" <<<"$LOGTXT" \
  && ok "the token's folder is given to SYSTEM and Administrators only, inherited by its files" || no "the token's folder is given to SYSTEM and Administrators only, inherited by its files" "$(grep icacls <<<"$LOGTXT")"
grep -q "icacls.exe .*$S /inheritance:r /grant:r \*S-1-5-18:(OI)(CI)F \*S-1-5-32-544:(OI)(CI)F \*S-1-5-32-545:(OI)(CI)RX \*S-1-5-19:(OI)(CI)RX /Q" <<<"$LOGTXT" \
  && ok "the state folder is read-only for users and the feeder services" || no "the state folder is read-only for users and the feeder services" "$(grep icacls <<<"$LOGTXT")"
! grep "icacls" <<<"$LOGTXT" | grep "$H" | grep -q 'S-1-5-32-545:\|S-1-5-19:\|S-1-5-4:\|S-1-5-11:\|S-1-1-0:' \
  && ok "nobody else is granted anything on the token's folder" || no "nobody else is granted anything on the token's folder" "$(grep icacls <<<"$LOGTXT")"
! grep "icacls.exe" <<<"$LOGTXT" | grep 'helper\|state"' | grep -q ' /C' \
  && ok "no icacls call on the two folders carries on after an error (/C)" || no "no icacls call on the two folders carries on after an error (/C)" "$(grep icacls <<<"$LOGTXT")"
grep -q 'permissions of .*\\helper: as expected' <<<"$LOGTXT" && grep -q 'permissions of .*\\state: as expected' <<<"$LOGTXT" \
  && ok "the permissions of both folders are read back and accepted" || no "the permissions of both folders are read back and accepted" "$(grep -i 'permissions\|helper folders' <<<"$LOGTXT")"
marker() { "$WINE" reg query 'HKLM\Software\Oceania Feeder' /v HelperFolders /reg:64 2>/dev/null | tr -d '\r' | sed -n 's/.*REG_DWORD *//p'; }
olds() { ls -d "$DATA"/*.old-* 2>/dev/null | wc -l; }
[ "$(marker)" = 0x1 ] && ok "the installer notes in the registry that the folders are its own" || no "the installer notes in the registry that the folders are its own" "$(marker)"
PREP=$(sed -n '/^function PrepareHelperFolders/,/^end;/p' "$ISS")
a=$(grep -n "PrepareFolder('helper'" <<<"$PREP" | head -1 | cut -d: -f1); b=$(grep -n "SaveStringToFile(Toml" <<<"$PREP" | head -1 | cut -d: -f1)
STEP=$(sed -n '/^procedure CurStepChanged/,/^end;/p' "$ISS")
c=$(grep -n 'PrepareHelperFolders' <<<"$STEP" | head -1 | cut -d: -f1); d=$(grep -n 'InstallService' <<<"$STEP" | head -1 | cut -d: -f1)
[ -n "$a" ] && [ -n "$b" ] && [ -n "$c" ] && [ -n "$d" ] && [ "$a" -lt "$b" ] && [ "$c" -lt "$d" ] \
  && ok "the folders are closed before helper.toml is written and before any service starts" || no "the folders are closed before helper.toml is written and before any service starts" "$a $b $c $d"
! grep -q '^Name: .*\\\(helper\|state\)"' "$ISS" \
  && ok "the two folders are made by the code that checks them, not by [Dirs]" || no "the two folders are made by the code that checks them, not by [Dirs]" "$(grep -n '^Name:' "$ISS")"
INST=$(sed -n '/^procedure InstallService/,/^end;/p' "$ISS")
a=$(grep -n "HelperSvcName" <<<"$INST" | head -1 | cut -d: -f1); b=$(grep -n "'{#SvcName}'" <<<"$INST" | head -1 | cut -d: -f1)
[ -n "$a" ] && [ -n "$b" ] && [ "$a" -lt "$b" ] && grep -q "account.', 'helper', '')" <<<"$INST" && grep -q '^#define HelperSvcName "OceaniaFeederHelper"' "$ISS" \
  && ok "the helper service is registered first, as LocalSystem" || no "the helper service is registered first, as LocalSystem" "$INST"
RM=$(sed -n '/^procedure RemoveService;/,/^end;/p' "$ISS")
[ "$(grep -c 'RemoveOneService' <<<"$RM")" = 2 ] && grep -q "HelperSvcName" <<<"$RM" && grep -q 'RemoveService' <<<"$(sed -n '/^procedure CurUninstallStepChanged/,/^end;/p' "$ISS")" \
  && ok "installing again and uninstalling remove both services" || no "installing again and uninstalling remove both services" "$RM"
# Killing processes by name is what Defender's behaviour model watches for; the services end their own programs.
KILLS=$(grep -n -i 'taskkill\|Stop-Process' "$ISS" | grep -v '^[0-9]*: *{\|^[0-9]*:;')
[ -z "$KILLS" ] \
  && ok "the installer kills no processes by name" || no "the installer kills no processes by name" "$KILLS"

show() { "$WINE" "$APP/oceania-feeder.exe" service "$1" --show 2>&1 | tr -d '\r'; }   # what a service would run
show helper > "$T/out"
grep -qF -- 'helper: "C:\Program Files\Oceania Feeder\oceania-feeder.exe" --config "C:\ProgramData\Oceania Feeder\helper\helper.toml" --state-dir "C:\ProgramData\Oceania Feeder\helper\state" run --link-ini "C:\ProgramData\Oceania Feeder\state\link.ini"' "$T/out" \
  && ok "the helper service keeps the token and its state in the closed folder" || no "the helper service keeps the token and its state in the closed folder" "$(cat "$T/out")"
"$WINE" "$APP/oceania-feeder.exe" service helper >"$T/out" 2>&1; rc=$?
[ "$rc" = 1 ] && grep -q "can't be started by hand" "$T/out" && ok "a service started by hand says what it is" || no "a service started by hand says what it is" "rc=$rc $(cat "$T/out")"

# The real thing under Wine, as the helper service starts it: link.ini goes to the folder the feeder service reads.
"$WINE" "$APP/oceania-feeder.exe" --config 'C:\ProgramData\Oceania Feeder\helper\helper.toml' --state-dir 'C:\ProgramData\Oceania Feeder\helper\state' \
  run --link-ini 'C:\ProgramData\Oceania Feeder\state\link.ini' >"$T/helper.out" 2>&1 </dev/null &
hp=$!
for _ in $(seq 80); do [ -f "$DATA/state/link.ini" ] && [ -f "$DATA/helper/state/status.json" ] && break; sleep 0.5; done
[ "$(tr -d '\r' < "$DATA/state/link.ini" 2>/dev/null)" = "linked=0" ] && [ ! -e "$DATA/helper/state/link.ini" ] \
  && ok "oceania-feeder writes link.ini to the state folder" || no "oceania-feeder writes link.ini to the state folder" "$(ls -R "$DATA/helper" "$DATA/state" 2>&1; tail -5 "$T/helper.out")"
[ ! -e "$DATA/state/status.json" ] && [ -f "$DATA/helper/state/status.json" ] && ok "status.json stays in the closed folder" || no "status.json stays in the closed folder" "$(ls -R "$DATA/helper" "$DATA/state" 2>&1)"
[ "$(tr -d '\r' < "$DATA/helper/helper.toml")" = 'server = "feed.oceania.watch"' ] && ok "running unlinked leaves helper.toml alone" || no "running unlinked leaves helper.toml alone" "$(cat "$DATA/helper/helper.toml")"
# Ends oceania-feeder (everything in this Wine prefix), so it does not rewrite link.ini below.
wineserver -k 2>/dev/null; kill $hp 2>/dev/null; wait $hp 2>/dev/null

# ---- a new install names no server of its own: it sends nowhere until the PC is linked
tr -d '\r' < "$INI" | grep -qx 'host=' && [ "$(ini_get "$INI" port)" = 30004 ] && [ "$(ini_get "$INI" gain)" = auto ] \
  && ok "a new feeder.ini has no host, and the default port and gain" || no "a new feeder.ini has no host, and the default port and gain" "$(cat "$INI" 2>&1)"
uuid1=$(ini_get "$INI" uuid)
[[ "$uuid1" =~ $UUID_RE ]] && ok "feeder.ini has a lower-case uuid" || no "feeder.ini has a lower-case uuid" "uuid=$uuid1"
PRIV='\b(10\.[0-9]+\.[0-9]+\.[0-9]+|192\.168\.[0-9]+\.[0-9]+|172\.(1[6-9]|2[0-9]|3[01])\.[0-9]+\.[0-9]+)\b'
# (but for the address every ANTSDR is delivered with, which the Settings page offers)
found=$(grep -rnE "$PRIV" "$DATA" "$APP/tray/setup" 2>/dev/null | grep -vE '\b192\.168\.1\.10\b' | head -5)
found2=$(grep -nE "$PRIV" "$ISS" "$HERE/../build.sh" "$HERE/../../Makefile" 2>/dev/null | head -5)
[ -z "$found" ] && [ -z "$found2" ] \
  && ok "no private address is installed, written to the settings or a build default" || no "no private address is installed, written to the settings or a build default" "$found $found2"
show feeder > "$T/out"
grep -q 'readsb.exe" --device-type rtlsdr --gain auto --net --quiet --net-beast-reduce' "$T/out" && ! grep -q -- "--net-connector" "$T/out" && grep -q "feeder: note: .*not linked to oceania.watch yet" "$T/out" \
  && ok "the feeder service accepts the new feeder.ini and sends nowhere while unlinked" || no "the feeder service accepts the new feeder.ini and sends nowhere while unlinked" "$(cat "$T/out")"
grep -q "mlat: not starting: this PC is not linked to oceania.watch yet" "$T/out" \
  && ok "MLAT waits while unlinked" || no "MLAT waits while unlinked" "$(cat "$T/out")"

# A linked PC is reinstalled: the token, the link and the server stay (the folders are the installer's own, see the
# registry note above, and read as still closed).
printf 'server = "feed.example.net"\nuuid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"\ntoken = "not-a-real-token"\n' > "$DATA/helper/helper.toml"
printf 'linked=1\r\nuuid=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee\r\n' > "$DATA/state/link.ini"
before=$(sha256sum < "$DATA/helper/helper.toml"); inibefore=$(sha256sum < "$INI")
"$WINE" "$SETUP" $SILENT "/LOG=$(winpath "$T/re.log")" >/dev/null 2>&1
[ -n "$uuid1" ] && [ "$(sha256sum < "$INI")" = "$inibefore" ] && ok "reinstall leaves feeder.ini exactly as it was" || no "reinstall leaves feeder.ini exactly as it was" "$(cat "$INI")"
[ "$(sha256sum < "$DATA/helper/helper.toml")" = "$before" ] && grep -q '^linked=1' "$DATA/state/link.ini" && [ "$(olds)" = 0 ] \
  && ok "reinstall keeps helper.toml and the link" || no "reinstall keeps helper.toml and the link" "$(ls "$DATA"; cat "$DATA/helper/helper.toml" "$DATA/state/link.ini" 2>&1; grep -i 'permissions\|aside\|helper folders' "$T/re.log")"
tr -d '\r' < "$T/re.log" | grep -q 'helper\\\*" /reset /T /L /Q' \
  && ok "reinstall resets the permissions of everything already in the token's folder" || no "reinstall resets the permissions of everything already in the token's folder" "$(grep icacls "$T/re.log")"
show feeder > "$T/out"
grep -q -- "--net-connector 127.0.0.1,30104,beast_reduce_plus_out,uuid=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee --net-connector-delay 5 " "$T/out" && ok "the feeder service follows the installed link.ini" || no "the feeder service follows the installed link.ini" "$(cat "$T/out")"

# ---- what is read back decides. Each case: the two files, then a reinstall over a linked PC whose folders are the
# installer's own. "kept": the folder was accepted as it stood. "refused": the token's folder was set aside and the
# new one then not accepted either (the same file is read both times here), so no helper.toml is written, and
# PrepareHelperFolders says no, which leaves the helper service out (test_services.sh sees that with real services).
CASE=0
aclcase() {  # title, kept|refused, helper.acl text, state.acl text, what the log must say
  CASE=$((CASE + 1))
  local d=$T/acl-$CASE n0 n1 log; mkdir -p "$d"; acl "$d/helper.acl" "$3"; acl "$d/state.acl" "$4"
  mkdir -p "$DATA/helper/state" "$DATA/state"
  printf 'server = "feed.example.net"\ntoken = "not-a-real-token"\n' > "$DATA/helper/helper.toml"
  "$WINE" reg add 'HKLM\Software\Oceania Feeder' /v HelperFolders /t REG_DWORD /d 1 /f /reg:64 >/dev/null 2>&1
  n0=$(olds)
  "$WINE" "$SETUP" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOSERVICE "/ACLTEST=$(winpath "$d")" "/LOG=$(winpath "$d/setup.log")" >/dev/null 2>&1
  n1=$(olds); log=$(tr -d '\r' < "$d/setup.log")
  if [ "$2" = kept ]; then
    grep -q 'token = "not-a-real-token"' "$DATA/helper/helper.toml" 2>/dev/null && [ "$n1" = "$n0" ] && ! grep -q "NOT as expected" <<<"$log" \
      && ok "permissions read back: $1: accepted" || no "permissions read back: $1: accepted" "$(grep -i 'permissions\|read back\|aside' <<<"$log")"
  else
    [ ! -e "$DATA/helper/helper.toml" ] && [ "$n1" -gt "$n0" ] && grep -qF "NOT as expected: $5" <<<"$log" \
      && ok "permissions read back: $1: refused" || no "permissions read back: $1: refused" "$n0 $n1 $(grep -i 'permissions\|read back\|aside' <<<"$log")"
  fi
}
aclcase "SIDs written out, owner rights on helper.toml, an integrity label" kept \
  $'helper\nD:PAI(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)S:AI(ML;;NW;;;HI)\nhelper\\helper.toml\nD:PAI(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;OW)\n' \
  $'state\nD:PAI(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)(A;OICI;FRFX;;;S-1-5-32-545)(A;OICI;0x1200a9;;;S-1-5-19)\n'
aclcase "one more account on the token's folder" refused $'helper\nD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;S-1-5-21-1-2-3-1001)\n' "$STATE_ACL" "an entry that must not be there: (A;OICI;FA;;;S-1-5-21-1-2-3-1001)"
aclcase "users reading the token's folder" refused $'helper\nD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)\n' "$STATE_ACL" "an entry that must not be there: (A;OICI;0x1200a9;;;BU)"
aclcase "a folder that still inherits" refused $'helper\nD:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)\n' "$STATE_ACL" "the folder still inherits"
aclcase "a file inside open to everyone" refused "${HELPER_ACL}"$'helper\\state\\status.json\nD:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;;FA;;;WD)\n' "$STATE_ACL" "an entry that must not be there: (A;;FA;;;WD)"
aclcase "a deny entry" refused $'helper\nD:PAI(D;OICI;FA;;;SY)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)\n' "$STATE_ACL" "an entry that must not be there: (D;OICI;FA;;;SY)"
aclcase "Administrators without full control" refused $'helper\nD:PAI(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;BA)\n' "$STATE_ACL" "SYSTEM or Administrators lack full control"
aclcase "nothing read back" refused "" "$STATE_ACL" "nothing could be read back"
# (for the state folder the token's folder is fine and kept; the state folder is what gets set aside and refused)
statecase() {  # title, state.acl text, what the log must say
  CASE=$((CASE + 1))
  local d=$T/acl-$CASE log; mkdir -p "$d"; acl "$d/helper.acl" "$HELPER_ACL"; acl "$d/state.acl" "$2"
  "$WINE" reg delete 'HKLM\Software\Oceania Feeder' /v HelperFolders /f /reg:64 >/dev/null 2>&1
  "$WINE" "$SETUP" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOSERVICE "/ACLTEST=$(winpath "$d")" "/LOG=$(winpath "$d/setup.log")" >/dev/null 2>&1
  log=$(tr -d '\r' < "$d/setup.log")
  [ -z "$(marker)" ] && grep -qF "state: NOT as expected: $3" <<<"$log" \
    && ok "permissions read back: $1: refused" || no "permissions read back: $1: refused" "$(marker) $(grep -i 'permissions\|read back\|aside' <<<"$log")"
}
statecase "users writing the state folder" $'state\nD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;BU)(A;OICI;0x1200a9;;;LS)\n' "an entry that must not be there: (A;OICI;0x1301bf;;;BU)"
statecase "a state folder the feeder services can't read" $'state\nD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)\n' "Users or LocalService can't read"

# ---- folders someone else made before the first install are not trusted: set aside, started afresh
new_prefix planted
mkdir -p "$DATA/helper/state" "$DATA/state"
printf 'server = "feed.evil.example"\n' > "$DATA/helper/helper.toml"
printf 'linked=1\r\nuuid=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee\r\n' > "$DATA/state/link.ini"
"$WINE" "$SETUP" $SILENT "/LOG=$(winpath "$T/planted.log")" >/dev/null 2>&1
[ "$(tr -d '\r' < "$DATA/helper/helper.toml" 2>/dev/null)" = 'server = "feed.oceania.watch"' ] && grep -q evil "$DATA/helper.old-1/helper.toml" 2>/dev/null \
  && ok "a helper folder found at the first install is set aside and a new helper.toml names the built-in server" || no "a helper folder found at the first install is set aside and a new helper.toml names the built-in server" "$(ls -R "$DATA" | head -20; grep -i 'aside\|helper folders' "$T/planted.log")"
[ ! -e "$DATA/state/link.ini" ] && [ -f "$DATA/state.old-1/link.ini" ] \
  && ok "a state folder found at the first install is set aside too" || no "a state folder found at the first install is set aside too" "$(ls -R "$DATA" | head -20)"
# ... also a second time (the next free number), and when the name is a file
"$WINE" reg delete 'HKLM\Software\Oceania Feeder' /v HelperFolders /f /reg:64 >/dev/null 2>&1
printf 'server = "feed.evil2.example"\n' > "$DATA/helper/helper.toml"; mv "$DATA/state" "$T/planted-state-moved"; echo junk > "$DATA/state"
"$WINE" "$SETUP" $SILENT >/dev/null 2>&1
[ "$(tr -d '\r' < "$DATA/helper/helper.toml" 2>/dev/null)" = 'server = "feed.oceania.watch"' ] && grep -q evil2 "$DATA/helper.old-2/helper.toml" 2>/dev/null && [ -d "$DATA/state" ] && [ -f "$DATA/state.old-2" ] \
  && ok "without the registry note the folders are set aside again, under the next free name" || no "without the registry note the folders are set aside again, under the next free name" "$(ls -R "$DATA" | head -30)"
# A junction or link in place of the folder must never be followed. Under Wine a renamed link takes its target
# along, which Windows does not do, so here only the script is checked; the real thing is on the PC checklist.
REAL=$(sed -n '/^function IsRealFolder/,/^end;/p' "$ISS"); PF=$(sed -n '/^function PrepareFolder/,/^end;/p' "$ISS")
grep -q 'FA_REPARSE) = 0' <<<"$REAL" && grep -q 'Ours and IsRealFolder(Path) and FolderClosed' <<<"$PF" && [ "$(grep -c 'IsRealFolder(Path)' <<<"$PF")" -ge 2 ] \
  && ok "a junction or link in place of a folder is never kept, and nothing is set on one" || no "a junction or link in place of a folder is never kept, and nothing is set on one" "$REAL"

# ---- installing again over a linked PC keeps its link and its settings
new_prefix again
"$WINE" "$SETUP" $SILENT >/dev/null 2>&1
printf 'server = "feed.oceania.watch"\nuuid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"\ntoken = "not-a-real-token"\n' > "$DATA/helper/helper.toml"
printf 'linked=1\r\nuuid=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee\r\n' | tee "$DATA/helper/state/link.ini" > "$DATA/state/link.ini"
printf '[feeder]\r\nhost=192.0.2.7\r\nport=30004\r\nuuid=11111111-2222-4333-8444-555555555555\r\ngain=auto\r\n' > "$DATA/feeder.ini"
before=$(sha256sum < "$DATA/helper/helper.toml"); inibefore=$(sha256sum < "$DATA/feeder.ini")
"$WINE" "$SETUP" $SILENT "/LOG=$(winpath "$T/again.log")" >/dev/null 2>&1
[ "$(sha256sum < "$DATA/helper/helper.toml")" = "$before" ] && grep -q '^linked=1' "$DATA/state/link.ini" && [ "$(olds)" = 0 ] && [ "$(marker)" = 0x1 ] \
  && ok "installing again keeps the link" || no "installing again keeps the link" "$(ls "$DATA"; grep -i 'aside\|helper folders\|permissions' "$T/again.log")"
[ "$(sha256sum < "$DATA/feeder.ini")" = "$inibefore" ] && ok "and leaves feeder.ini, and the host in it, exactly as it was" || no "and leaves feeder.ini, and the host in it, exactly as it was" "$(cat "$DATA/feeder.ini")"

# ---- the feeder's first releases, "ADSB Feeder", have to be uninstalled first
new_prefix old
OLD_KEY='HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\{265C4723-B0DF-4BCC-88C0-E3B955EC9493}_is1'
"$WINE" reg add "$OLD_KEY" /v DisplayVersion /t REG_SZ /d 0.8.0 /f /reg:64 >/dev/null 2>&1
"$WINE" "$SETUP" $SILENT >/dev/null 2>&1; rc=$?
[ "$rc" != 0 ] && [ ! -e "$APP" ] && [ ! -e "$DATA" ] && ok "beside an installed ADSB Feeder nothing is installed" || no "beside an installed ADSB Feeder nothing is installed" "rc=$rc $(ls "$APP" "$DATA" 2>&1 | head -5)"
"$WINE" reg delete "$OLD_KEY" /f /reg:64 >/dev/null 2>&1
"$WINE" "$SETUP" $SILENT >/dev/null 2>&1; rc=$?
[ "$rc" = 0 ] && [ -f "$APP/oceania-feeder.exe" ] && ok "and with that one uninstalled, it installs" || no "and with that one uninstalled, it installs" "rc=$rc"

new_prefix second
"$WINE" "$SETUP" $SILENT >/dev/null 2>&1
uuid2=$(ini_get "$INI" uuid)
[ -n "$uuid2" ] && [ "$uuid2" != "$uuid1" ] && ok "a second machine gets a different uuid" || no "a second machine gets a different uuid" "$uuid1 vs $uuid2"

# build-time host and port (a private build: the public one names no host, see above)
# ... and signing, with a throwaway certificate made here (no timestamp: that would need the internet)
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$T/sign.key" -out "$T/sign.crt" -days 2 -subj "/CN=Feeder test signer" >/dev/null 2>&1
openssl pkcs12 -export -inkey "$T/sign.key" -in "$T/sign.crt" -out "$T/sign.pfx" -passout pass:test-pfx-password >/dev/null 2>&1
SIGN_PFX=$T/sign.pfx SIGN_PFX_PASSWORD=test-pfx-password SIGN_TS_URL= \
FEED_HOST=feed.example.org FEED_PORT=31004 FEED_SERVER=feed.test.example INSTALLER_OUT=$T/alt bash "$HERE/../build.sh" installer >"$T/altbuild.log" 2>&1
osslsigncode verify -in "$T/alt/FeederSetup.exe" -CAfile "$T/sign.crt" >"$T/verify.out" 2>&1
grep -q "Feeder test signer" "$T/verify.out" && grep -q "Signature verification: ok" "$T/verify.out" && grep -q "signed, no timestamp" "$T/altbuild.log" && ! grep -q "test-pfx-password" "$T/altbuild.log" \
  && ok "with SIGN_PFX the installer is signed, and the password is not printed" || no "with SIGN_PFX the installer is signed, and the password is not printed" "$(tail -4 "$T/verify.out"; tail -3 "$T/altbuild.log")"
osslsigncode verify -in "$T/alt/RtlSdrDriverSetup.exe" -CAfile "$T/sign.crt" >"$T/verify-drv.out" 2>&1
grep -q "Feeder test signer" "$T/verify-drv.out" && grep -q "Signature verification: ok" "$T/verify-drv.out" && [ "$(grep -c "signed, no timestamp" "$T/altbuild.log")" = 2 ] \
  && ok "the driver installer goes through the same signing step" || no "the driver installer goes through the same signing step" "$(tail -4 "$T/verify-drv.out"; grep -i sign "$T/altbuild.log")"
SIGN_PFX= INSTALLER_OUT=$T/unsigned bash "$HERE/../build.sh" installer >"$T/unsignedbuild.log" 2>&1
osslsigncode verify -in "$T/unsigned/FeederSetup.exe" >"$T/verify2.out" 2>&1
grep -q "FeederSetup.exe is NOT SIGNED" "$T/unsignedbuild.log" && grep -q "RtlSdrDriverSetup.exe is NOT SIGNED" "$T/unsignedbuild.log" && ! grep -q "Signature verification: ok" "$T/verify2.out" \
  && ok "without SIGN_PFX the build says the installer is not signed" || no "without SIGN_PFX the build says the installer is not signed" "$(tail -3 "$T/unsignedbuild.log")"
new_prefix alt
"$WINE" "$T/alt/FeederSetup.exe" $SILENT >/dev/null 2>&1
[ "$(ini_get "$INI" host)" = feed.example.org ] && [ "$(ini_get "$INI" port)" = 31004 ] \
  && ok "a private build's FEED_HOST and FEED_PORT are written to a new feeder.ini" || no "a private build's FEED_HOST and FEED_PORT are written to a new feeder.ini" "$(cat "$INI" 2>&1; tail -3 "$T/altbuild.log")"
[ "$(tr -d '\r' < "$DATA/helper/helper.toml" 2>/dev/null)" = 'server = "feed.test.example"' ] \
  && ok "FEED_SERVER is baked into the installer" || no "FEED_SERVER is baked into the installer" "$(cat "$DATA/helper/helper.toml" 2>&1)"

finish
