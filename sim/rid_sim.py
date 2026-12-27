#!/usr/bin/env python3
"""rid-sim: made-up DJI DroneID drones over Sydney Harbour, posted to oceania.watch for testing.

Runs by hand on a linked Linux feeder and stops by itself (default 30 minutes). It reads the
feeder's server and token from /etc/oceania-feeder/feeder.toml (run it with sudo, or as a member of
the oceania-feeder group) and posts to https://<server>/feed/rid every 2 seconds, as receiver "sim":
oceania.watch shows these drones as simulated and leaves them out of its statistics. Nothing here
is real: the serial numbers start with SIM, and the flights, pilots and home points are made up.

    sudo python3 rid_sim.py                # 30 minutes
    sudo python3 rid_sim.py --minutes 5
    python3 rid_sim.py --dry-run           # print one post, send nothing

Or, to test the ANTSDR path end to end, act as the ANTSDR: send its firmware's text lines to a
second `oceania-feeder drones --antsdr 127.0.0.1 --port 52003 --sim`, which posts them as simulated:

    python3 rid_sim.py --antsdr-lines 127.0.0.1:52003 --minutes 10
"""
import argparse
import json
import math
import socket
import sys
import time
import tomllib
import urllib.error
import urllib.request

CONFIG = "/etc/oceania-feeder/feeder.toml"
EVERY = 2.0
MAX_MINUTES = 240

# Each flight: serial, model, pilot (and home) point on the shore, and a path of (lat, lon, height m)
# flown in a loop at `speed` m/s. All over Sydney Harbour, near the Opera House.
FLIGHTS = [
    {
        "serial": "SIM0000000000001",
        "model": "DJI Mini 4 Pro",
        "pilot": (-33.8597, 151.2223),  # Mrs Macquarie's Chair
        "speed": 8.0,
        "path": [(-33.8580, 151.2230, 60), (-33.8547, 151.2257, 90), (-33.8530, 151.2215, 90),
                 (-33.8556, 151.2180, 70)],
    },
    {
        "serial": "SIM0000000000002",
        "model": "DJI Air 3",
        "pilot": (-33.8490, 151.2150),  # Kirribilli
        "speed": 12.0,
        "path": [(-33.8500, 151.2140, 80), (-33.8545, 151.2160, 110), (-33.8568, 151.2153, 110),
                 (-33.8520, 151.2105, 100)],
    },
    {
        "serial": "SIM0000000000003",
        "model": "DJI Mavic 3 Enterprise",
        "pilot": (-33.8610, 151.2180),  # Farm Cove
        "speed": 5.0,
        # a survey: back and forth over Farm Cove
        "path": [(-33.8590, 151.2160, 50), (-33.8590, 151.2200, 50), (-33.8582, 151.2200, 50),
                 (-33.8582, 151.2160, 50), (-33.8574, 151.2160, 50), (-33.8574, 151.2200, 50)],
    },
]

M_PER_DEG = 111_320.0


def metres(a, b):
    """Metres east and north from a to b."""
    return ((b[1] - a[1]) * M_PER_DEG * math.cos(math.radians(a[0])), (b[0] - a[0]) * M_PER_DEG)


def where(flight, t):
    """Position, height and velocity (east, north, up) of a flight t seconds after it started."""
    pts = flight["path"]
    legs = []
    for i, a in enumerate(pts):
        b = pts[(i + 1) % len(pts)]
        e, n = metres(a, b)
        legs.append((a, b, math.hypot(e, n), e, n))
    lap = sum(leg[2] for leg in legs) / flight["speed"]
    s = (t % lap) * flight["speed"]
    for a, b, length, e, n in legs:
        if s <= length:
            f = s / length if length else 0.0
            lat = a[0] + (b[0] - a[0]) * f
            lon = a[1] + (b[1] - a[1]) * f
            h = a[2] + (b[2] - a[2]) * f
            v = flight["speed"] / length if length else 0.0
            return lat, lon, h, e * v, n * v, (b[2] - a[2]) * v
        s -= length
    a = pts[0]
    return a[0], a[1], a[2], 0.0, 0.0, 0.0


def messages(t):
    out = []
    for f in FLIGHTS:
        lat, lon, h, ve, vn, vu = where(f, t)
        out.append({
            "via": "dji",
            "serial": f["serial"],
            "model": f["model"],
            "lat": round(lat, 7), "lon": round(lon, 7),
            "alt": round(h + 5, 1), "height": round(h, 1),
            "speed_e": round(ve, 2), "speed_n": round(vn, 2), "speed_u": round(vu, 2),
            "pilot_lat": f["pilot"][0], "pilot_lon": f["pilot"][1],
            "home_lat": f["pilot"][0], "home_lon": f["pilot"][1],
            "freq": 5756.5, "rssi": -70,
        })
    return {"receiver": "sim", "msgs": out}


def antsdr_lines(t):
    """The same drones as the ANTSDR's newer firmware writes them (speeds in cm/s, altitude / 10)."""
    out = []
    for f in FLIGHTS:
        lat, lon, h, ve, vn, vu = where(f, t)
        p = f["pilot"]
        out.append(f"dji_O,3,5756.5,-70,{f['model']}(0),{f['serial']},{lon:.7f},{lat:.7f},"
                   f"{p[1]},{p[0]},{p[1]},{p[0]},{(h + 5) / 10:.2f}|{h:.1f},"
                   f"{ve * 100:.0f}|{vn * 100:.0f}|{vu * 100:.0f};\r\n")
    return "".join(out)


def as_antsdr(target, minutes):
    host, port = target.rsplit(":", 1)
    stop = time.monotonic() + minutes * 60
    start = time.monotonic()
    with socket.create_connection((host, int(port)), timeout=10) as s:
        print(f"rid-sim: sending ANTSDR lines to {target} for {minutes:g} minutes; Ctrl-C stops")
        while time.monotonic() < stop:
            s.sendall(antsdr_lines(time.monotonic() - start).encode())
            time.sleep(1.0)
    print("rid-sim: done")
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--minutes", type=float, default=30, help=f"how long to run (at most {MAX_MINUTES})")
    ap.add_argument("--dry-run", action="store_true", help="print one post and stop")
    ap.add_argument("--antsdr-lines", metavar="HOST:PORT",
                    help="act as the ANTSDR: send its text lines to a oceania-feeder drones --sim")
    args = ap.parse_args()
    if args.antsdr_lines:
        if not 0 < args.minutes <= MAX_MINUTES:
            sys.exit(f"--minutes must be between 0 and {MAX_MINUTES}")
        return as_antsdr(args.antsdr_lines, args.minutes)
    if args.dry_run:
        print(json.dumps(messages(0.0), indent=1))
        return 0
    if not 0 < args.minutes <= MAX_MINUTES:
        sys.exit(f"--minutes must be between 0 and {MAX_MINUTES}")
    try:
        with open(CONFIG, "rb") as fh:
            cfg = tomllib.load(fh)
        server, token = cfg["server"], cfg["token"]
    except (OSError, KeyError, tomllib.TOMLDecodeError) as e:
        sys.exit(f"can't read the feeder's settings in {CONFIG} ({type(e).__name__}); "
                 "is this feeder linked, and are you root or in the oceania-feeder group?")
    url = f"https://{server}/feed/rid"
    start = time.monotonic()
    stop = start + args.minutes * 60
    sent = errors = 0
    print(f"rid-sim: {len(FLIGHTS)} simulated drones to {url} for {args.minutes:g} minutes; Ctrl-C stops")
    while time.monotonic() < stop:
        body = json.dumps(messages(time.monotonic() - start)).encode()
        req = urllib.request.Request(url, data=body, method="POST", headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/json",
            "User-Agent": "oceania-feeder rid-sim",
        })
        try:
            with urllib.request.urlopen(req, timeout=10) as r:
                r.read(4096)
            sent += 1
        except urllib.error.HTTPError as e:
            errors += 1
            print(f"rid-sim: the server answered {e.code}", file=sys.stderr)
            if e.code in (401, 403, 404):
                return 1
        except (urllib.error.URLError, TimeoutError) as e:
            errors += 1
            print(f"rid-sim: no answer ({e})", file=sys.stderr)
        time.sleep(EVERY)
    print(f"rid-sim: done, {sent} posts, {errors} errors")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        print("\nrid-sim: stopped")
