# shellcheck shell=bash
# What the install tests share; sourced by inside.sh and scratch.sh with $name and $out set.
# shellcheck disable=SC2034,SC2154 # used by, and set in, the scripts that source this
PASS=0 FAIL=0
pass() { PASS=$((PASS + 1)); echo "PASS $*"; }
fail() { FAIL=$((FAIL + 1)); echo "FAIL $*"; }
check() { local what=$1; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
has() { grep -qF -- "$2" "$1"; }
V1=/tl/v1 V2=/tl/v2
B1=$(ls "$V1"/oceania-feeder-*-linux.tar.gz) B2=$(ls "$V2"/oceania-feeder-*-linux.tar.gz)
STANDIN=/var/lib/tl-standin
CONFIG=/etc/oceania-feeder/feeder.toml

# What the tests compare before and after: every file outside the volatile places (path, type,
# mode, owner), the content of every file under /etc, /usr, /opt and /var/lib, the unit files and
# their states, the users and groups, and the installed packages. Left out: /proc, /sys, /dev, /run,
# /tmp, /var/tmp, /var/log, /var/cache, the stand-in's records, and systemd's own state in
# /var/lib/systemd (checked separately for our names). The backups shadow's tools keep
# (/etc/passwd- etc.) are in: useradd and userdel rewrite them.
snapshot() {
  local f=$out/snap-$1
  {
    echo "## files"
    find / -xdev \( -path /proc -o -path /sys -o -path /dev -o -path /run -o -path /tmp -o -path /var/tmp \
      -o -path /var/log -o -path /var/cache -o -path /tl -o -path "$STANDIN" -o -path /var/lib/systemd \) -prune \
      -o -printf '%p %y %m %u %g\n' | sort
    echo "## contents"
    find /etc /usr /opt /var/lib -xdev \( -path /var/lib/systemd -o -path "$STANDIN" \) -prune -o -type f -print0 |
      sort -z | xargs -0 sha256sum
    echo "## units"
    systemctl list-unit-files --no-legend --no-pager | sort
    echo "## users"
    getent passwd | sort
    getent group | sort
    echo "## packages"
    dpkg-query -W | sort
    echo "## systemd state with our name"
    find /var/lib/systemd /etc/systemd -name '*oceania*' 2>/dev/null | sort
  } >"$f" 2>/dev/null
}
same_as_before() {
  snapshot "$1"
  if diff -u "$out/snap-before" "$out/snap-$1" >"$out/diff-$1"; then
    return 0
  fi
  head -40 "$out/diff-$1"
  return 1
}
# receiver_hears <real|idle>: restarts the existing receiver with aircraft, or with heartbeats only. Until this
# restart of the tests' own it must have run untouched; pid0 is the process to compare with from here on.
receiver_hears() {
  local d=/run/systemd/system/readsb.service.d
  check "before the receiver hears $1: it kept running untouched" [ "$(receiver_pid)" = "$pid0" ]
  rm -rf "$d"
  if [ "$1" != real ]; then
    mkdir -p "$d"
    printf '[Service]\nExecStart=\nExecStart=/usr/bin/python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30005 --mode %s\n' "$1" >"$d/tl.conf"
  fi
  systemctl daemon-reload
  systemctl restart readsb.service
  for _ in $(seq 100); do ss -ltn | grep -q 127.0.0.1:30005 && break; sleep 0.1; done
  pid0=$(receiver_pid)
}
receiver_pid() { systemctl show -p MainPID --value readsb.service; }
run_install() { # run_install <log name> <args...> (stdin: the caller's)
  local log=$out/$1.log
  shift
  "$@" >"$log" 2>&1
  local rc=$?
  echo "--- $log (exit $rc)"
  sed 's/^/    | /' "$log"
  return $rc
}
fakebin() { # a PATH folder with one replaced command
  mkdir -p "/var/tmp/fake-$1"
  echo "$2" >"/var/tmp/fake-$1/$3"
  chmod +x "/var/tmp/fake-$1/$3"
  echo "/var/tmp/fake-$1"
}
DROPIN=/etc/systemd/system/oceania-feeder-helper.service.d
# The files of ours that an upgrade changes, with their contents, modes and owners.
our_tree() {
  find /opt/oceania-feeder /etc/oceania-feeder /etc/systemd/system/oceania-feeder-*.service -printf '%p %y %m %u %g\n' | sort
  find /opt/oceania-feeder /etc/oceania-feeder /etc/systemd/system/oceania-feeder-*.service -type f -print0 | sort -z | xargs -0 sha256sum
}
stopped_part() { sed -n '/^Stopped:/,$p' "$1"; } # the "Stopped: ... What to do: ..." part of a log
stopped_has() { stopped_part "$1" | grep -q -- "$2"; }
stopped_lacks() { ! stopped_part "$1" | grep -q -- "$2"; }
beast_file() { echo "$STANDIN/beast-$(sed -n 's/^uuid = "\(.*\)"/\1/p' $CONFIG).bin"; }
size_of() { stat -c %s "$1" 2>/dev/null || echo 0; }
# Linking runs in the background, as a person would leave it waiting while they approve the code.
BG=""
start_bg() { # start_bg <log name> <command...>: no terminal, no standard input (as over ssh without one)
  local log=$out/$1.log
  shift
  "$@" >"$log" 2>&1 </dev/null &
  BG=$!
}
shown_code() { # shown_code <log>: the code the log shows (waits up to 240 s for it)
  local c
  for _ in $(seq 1 240); do
    c=$(sed -n 's|^Open: https://my\.feed\.test/link?code=\([A-Z0-9-]*\)$|\1|p' "$1" | tail -n 1)
    if [ -n "$c" ]; then echo "$c"; return 0; fi
    kill -0 "$BG" 2>/dev/null || return 1
    sleep 1
  done
  return 1
}
finish_bg() { # finish_bg <log name>: waits for the background run (120 s at most) and shows its log
  local rc
  for _ in $(seq 1 120); do
    kill -0 "$BG" 2>/dev/null || break
    sleep 1
  done
  kill "$BG" 2>/dev/null
  wait "$BG"
  rc=$?
  echo "--- $out/$1.log (exit $rc)"
  sed 's/^/    | /' "$out/$1.log"
  return $rc
}
approve() { python3 /usr/local/lib/tl/server_sim.py approve "$@" >/dev/null; } # the owner presses Link on the website
last_start() { # last_start <key>: that field of the last link request the stand-in got
  python3 -c "
import json,os,sys
f='$STANDIN/connections.jsonl'  # (absent until the stand-in records anything)
ev=[json.loads(l) for l in open(f) if '\"link_start\"' in l] if os.path.exists(f) else []
print(ev[-1].get(sys.argv[1]) if ev else 'none')" "$1"
}
feed_with_token() { # feed_with_token <token> <seconds>: the stand-in accepted a feed connection with it
  for _ in $(seq 1 "$2"); do
    grep -q "\"path\": \"/feed/beast\", \"token\": \"$1\".*\"status\": 101" "$STANDIN/connections.jsonl" 2>/dev/null && return 0
    sleep 1
  done
  return 1
}
MLAT_UNIT=oceania-feeder-mlat
POSITION_LINE='The antenna position is set on the website now: my.oceania.watch → your feeder → Set location.'
mlat_pid() { systemctl show -p MainPID --value $MLAT_UNIT; }
mlat_handshakes() { # mlat_handshakes <uuid>: how many MLAT handshakes carrying that uuid (and an RTL-SDR's clock type) the stand-in got, signed in as that feeder
  python3 -c "
import json,os,sys
f='$STANDIN/connections.jsonl'
ev=[json.loads(l) for l in open(f)] if os.path.exists(f) else []
print(sum(1 for e in ev if e.get('event')=='mlat_handshake' and e.get('uuid')==sys.argv[1] and (e.get('handshake') or {}).get('uuid')==sys.argv[1] and (e.get('handshake') or {}).get('clock_type')=='dump1090'))" "$1"
}
wait_mlat_handshake() { # wait_mlat_handshake <uuid> <more than this many> <seconds>
  for _ in $(seq 1 "$3"); do
    [ "$(mlat_handshakes "$1")" -gt "$2" ] && return 0
    sleep 1
  done
  return 1
}
no_mlat_yet() { # the MLAT service isn't started or enabled, and nothing reached the server's MLAT path
  ! systemctl is-active --quiet $MLAT_UNIT && ! systemctl is-enabled --quiet $MLAT_UNIT 2>/dev/null &&
    ! grep -q '/feed/mlat' "$STANDIN/connections.jsonl" 2>/dev/null
}
wait_growth() { # wait_growth <file> <from size> <seconds>
  for _ in $(seq 1 "$3"); do
    [ "$(size_of "$1")" -gt $(($2 + 500)) ] && return 0
    sleep 1
  done
  return 1
}

