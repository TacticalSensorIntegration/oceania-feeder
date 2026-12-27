# Shared helpers for the Wine-based tests. Source from a test_*.sh script.
set -u
WINE=${WINE:-$(command -v wine || echo /usr/lib/wine/wine64)}
export WINEDEBUG=-all
export WINEPREFIX=${WINEPREFIX:-$(mktemp -d)/prefix}
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PASS=0; FAIL=0
ok() { PASS=$((PASS+1)); echo "ok   - $1"; }
no() { FAIL=$((FAIL+1)); echo "FAIL - $1"; [ $# -gt 1 ] && echo "       $2"; return 0; }
winpath() { "$WINE" winepath.exe -w "$1" 2>/dev/null | tr -d '\r'; }
finish() { echo "$PASS passed, $FAIL failed"; [ "$FAIL" -eq 0 ]; }
# wait_for <n> <command...>: tries the command every half second, n times at most.
wait_for() { local n=$1; shift; for _ in $(seq "$n"); do "$@" >/dev/null 2>&1 && return 0; sleep 0.5; done; return 1; }
ini_get() { tr -d '\r' < "$1" | sed -n "s/^$2=//p" | head -1; }

# Wine has no folder permissions, so what the installer reads back comes from the files /ACLTEST names. These are as
# icacls /save writes them (UTF-16) for the helper and state folders closed as intended.
HELPER_ACL=$'helper\nD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)\nhelper\\helper.toml\nD:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)\nhelper\\state\nD:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)\n'
STATE_ACL=$'state\nD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;0x1200a9;;;LS)\nstate\\link.ini\nD:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;BU)(A;ID;0x1200a9;;;LS)\n'
acl() { python3 -c 'import sys; open(sys.argv[1],"wb").write(sys.argv[2].replace("\n","\r\n").encode("utf-16-le"))' "$1" "$2"; }   # acl <file> <text>
closed_acls() { mkdir -p "$1"; acl "$1/helper.acl" "$HELPER_ACL"; acl "$1/state.acl" "$STATE_ACL"; }   # closed_acls <folder>
