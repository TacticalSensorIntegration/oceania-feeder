#!/usr/bin/env bash
# Tests RtlSdrDriverSetup.exe (the RTL-SDR USB driver's own installer) under Wine, as far as Wine goes: what it
# contains, where it puts it, that it starts the driver tool for both device IDs, and what its uninstaller leaves.
# The driver itself cannot be installed under Wine, so the tool is not run here: DRIVER_DRYRUN=1 makes the script
# write its command lines to the log instead. The page, the real install and the certificate need a real PC.
. "$(dirname "$0")/lib.sh"
OUT_DIR=${OUT:-/out}
SETUP=$OUT_DIR/RtlSdrDriverSetup.exe
T=$(mktemp -d)
export WINEPREFIX=$T/prefix
PF="$WINEPREFIX/drive_c/Program Files"
APP="$PF/RTL-SDR USB driver (oceania.watch feeder)"
ISS=$HERE/../driver/driver.iss
CMD=$HERE/../driver/install-driver.cmd
KEY='HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\{837E2AEE-8385-4B01-A7DD-86AF78D2C5CB}_is1'
val() { "$WINE" reg query "$KEY" /v "$1" /reg:64 2>/dev/null | tr -d '\r' | sed -n 's/.*REG_SZ *//p'; }

if [ ! -f "$SETUP" ]; then no "RtlSdrDriverSetup.exe exists" "$SETUP not found"; finish; exit 1; fi

DRIVER_DRYRUN=1 "$WINE" "$SETUP" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART "/LOG=$(winpath "$T/setup.log")" >/dev/null 2>&1; rc=$?
[ "$rc" = 0 ] && ok "a silent install exits 0 when the driver script succeeds" || no "a silent install exits 0 when the driver script succeeds" "rc=$rc $(tail -5 "$T/setup.log")"
got=$(cd "$APP" 2>/dev/null && find . -type f | sed 's#^\./##' | grep -v '^unins000\.' | sort | tr '\n' ' ')
[ "$got" = "driver-install.log install-driver.cmd licenses/libwdi-COPYING.txt wdi-simple.exe " ] \
  && ok "it installs the driver tool, its script and its licence, and nothing else" || no "it installs the driver tool, its script and its licence, and nothing else" "$got"
[ "$(val DisplayName)" = "RTL-SDR USB driver for the oceania.watch feeder" ] && [ "$(val DisplayVersion)" = 1.0.0 ] \
  && ok "it is listed under its own name, version 1.0.0" || no "it is listed under its own name, version 1.0.0" "$(val DisplayName) $(val DisplayVersion)"
[ ! -e "$WINEPREFIX/drive_c/ProgramData/Oceania Feeder" ] && [ ! -e "$PF/Oceania Feeder" ] && [ -z "$("$WINE" reg query 'HKLM\System\CurrentControlSet\Services' 2>/dev/null | grep -i 'OceaniaFeeder')" ] \
  && ok "it makes no feeder folder, no ProgramData folder and no service" || no "it makes no feeder folder, no ProgramData folder and no service" "$(ls "$WINEPREFIX/drive_c/ProgramData" "$PF")"
LOGTXT=$(tr -d '\r' < "$APP/driver-install.log" 2>/dev/null)
n=$(grep -c '^dry run: wdi-simple.exe --vid 0x0bda --pid 0x28\(38\|32\) --iid 0 --type 0 --name "RTL-SDR (Bulk-In, Interface 0)" --dest ".*rtlsdr-driver" --log 0$' <<<"$LOGTXT")
[ "$n" = 2 ] && grep -q -- '--pid 0x2838 ' <<<"$LOGTXT" && grep -q -- '--pid 0x2832 ' <<<"$LOGTXT" \
  && ok "the driver tool is started for both RTL-SDR device IDs" || no "the driver tool is started for both RTL-SDR device IDs" "$LOGTXT"
! grep -v '^rem ' "$CMD" | grep -q -- '--stealth-cert\|--cert\|ProgramData' \
  && ok "the script passes no certificate option and writes nothing under ProgramData" || no "the script passes no certificate option and writes nothing under ProgramData"
tr -d '\r' < "$T/setup.log" | grep -q 'install-driver.cmd -> 0' && ok "the installer logs the script's result" || no "the installer logs the script's result" "$(grep -i driver "$T/setup.log" | tail -3)"

# The script reports failure: exit code 1, and the installer's log says so.
DRIVER_DRYRUN=fail "$WINE" "$SETUP" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART "/LOG=$(winpath "$T/setup2.log")" >/dev/null 2>&1; rc=$?
[ "$rc" = 1 ] && tr -d '\r' < "$T/setup2.log" | grep -q 'install-driver.cmd -> 1' \
  && ok "when the driver does not go in, the installer exits 1" || no "when the driver does not go in, the installer exits 1" "rc=$rc $(tail -4 "$APP/driver-install.log" 2>&1)"
# The tool itself, for what that is worth under Wine (whose driver installation is a stand-in that accepts
# anything): it takes the command line as the script writes it, for both IDs, and the script passes its result on.
timeout 300 "$WINE" "$SETUP" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART "/LOG=$(winpath "$T/setup3.log")" >/dev/null 2>&1; rc=$?
L3=$(tr -d '\r' < "$APP/driver-install.log" | sed -n '/^====/h;//!H;$!d;x;p')
[ "$rc" = 0 ] && [ "$(grep -c 'Installing driver' <<<"$L3")" = 2 ] && [ "$(grep -c '^exit code: 0$' <<<"$L3")" = 2 ] && ! grep -qi 'usage\|unrecognized\|invalid option' <<<"$L3" \
  && ok "wdi-simple accepts the script's command line for both device IDs" || no "wdi-simple accepts the script's command line for both device IDs" "rc=$rc $L3"

# The script and the page, as written.
CODE=$(sed -n '/^\[Code\]/,$p' "$ISS")
a=$(grep -n "CreateOutputMsgMemoPage" <<<"$CODE" | head -1 | cut -d: -f1); b=$(grep -n "install-driver.cmd" <<<"$CODE" | head -1 | cut -d: -f1)
[ -n "$a" ] && [ -n "$b" ] && [ "$a" -lt "$b" ] && grep -q "CurStep = ssPostInstall" <<<"$CODE" && [ "$(grep -c 'Exec(' <<<"$CODE")" = 1 ] \
  && ok "the driver script is the only thing run, and only after the page (at the install step)" || no "the driver script is the only thing run, and only after the page (at the install step)"
for w in "WinUSB driver" "0BDA:2838" "trusted root certificates and trusted publishers" "once per PC" "not needed again when the feeder is upgraded" "leaves the driver in place" "press Install"; do
  grep -qF "$w" "$ISS" || { no "the page says: $w"; continue; }; ok "the page says: $w"
done
! grep -v '^;' "$ISS" | grep -qi '\[Run\]\|\[Icons\]\|\[Registry\]\|\[Dirs\]\|commonappdata\|shawl\|sc\.exe\|powershell\|taskkill' \
  && ok "the driver installer has no service, shortcut, registry, ProgramData or PowerShell step" || no "the driver installer has no service, shortcut, registry, ProgramData or PowerShell step"
grep -q '^AppId={{837E2AEE-8385-4B01-A7DD-86AF78D2C5CB}' "$ISS" && ! grep -q '42F93DE8-1F58-4C10-B0B2-83E77C22D9F8' "$ISS" \
  && ok "it has its own AppId, not the feeder's" || no "it has its own AppId, not the feeder's"

# Uninstall: its own files go; nothing in it touches the driver.
"$WINE" "$(winpath "$APP/unins000.exe")" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART >/dev/null 2>&1; rc=$?
for _ in $(seq 40); do [ ! -e "$APP/wdi-simple.exe" ] && [ ! -e "$APP/unins000.exe" ] && break; sleep 0.5; done
[ "$rc" = 0 ] && [ ! -e "$APP/wdi-simple.exe" ] && [ ! -e "$APP/driver-install.log" ] && [ -z "$(val DisplayName)" ] \
  && ok "uninstall removes its files, its log and its entry" || no "uninstall removes its files, its log and its entry" "rc=$rc $(ls "$APP" 2>&1)"
! grep -qi 'UninstallRun\|CurUninstallStepChanged\|pnputil\|devcon' "$ISS" \
  && ok "the uninstaller runs nothing: the driver stays" || no "the uninstaller runs nothing: the driver stays"

finish
