#!/usr/bin/env python3
"""Beast-format ADS-B simulator: pushes synthetic DF17 traffic to a readsb Beast input.

Generates aircraft flying circles around a centre point, with valid CRC, CPR-encoded
airborne positions (even/odd), identification (callsign) and airborne velocity.

  python3 sim/beast_sim.py --host 127.0.0.1 --port 30004 --lat -33.8568 --lon 151.2153 -n 5 --duration 120

Test tool only: frames are synthetic. Do not feed them into a public aggregator.
"""
import argparse
import math
import random
import socket
import time

NZ = 15
CHARSET = "#ABCDEFGHIJKLMNOPQRSTUVWXYZ##### ###############0123456789######"
CRC_POLY = 0xFFF409  # Mode S generator (without the x^24 term)


def crc24(data: bytes) -> int:
    crc = 0
    for byte in data:
        crc ^= byte << 16
        for _ in range(8):
            crc <<= 1
            if crc & 0x1000000:
                crc ^= 0x1000000 | CRC_POLY
    return crc & 0xFFFFFF


def df17(icao: int, me: int) -> bytes:
    head = bytes([0x8D]) + icao.to_bytes(3, "big") + me.to_bytes(7, "big")
    return head + crc24(head).to_bytes(3, "big")


def nl(lat: float) -> int:
    if lat == 0:
        return 59
    if abs(lat) >= 87:
        return 2 if abs(lat) == 87 else 1
    a = 1 - math.cos(math.pi / (2 * NZ))
    b = math.cos(math.pi / 180 * abs(lat)) ** 2
    return int(math.floor(2 * math.pi / math.acos(1 - a / b)))


def cpr_encode(lat: float, lon: float, odd: int) -> tuple[int, int]:
    dlat = 360.0 / (4 * NZ - odd)
    yz = math.floor(2**17 * (lat % dlat) / dlat + 0.5)
    rlat = dlat * (yz / 2**17 + math.floor(lat / dlat))
    dlon = 360.0 / max(nl(rlat) - odd, 1)
    xz = math.floor(2**17 * (lon % dlon) / dlon + 0.5)
    return yz & 0x1FFFF, xz & 0x1FFFF


def me_position(lat: float, lon: float, alt_ft: float, odd: int) -> int:
    n = int(round((alt_ft + 1000) / 25))
    alt12 = ((n & 0x7F0) << 1) | 0x10 | (n & 0xF)
    yz, xz = cpr_encode(lat, lon, odd)
    tc = 11
    return (tc << 51) | (alt12 << 36) | (odd << 34) | (yz << 17) | xz


def me_ident(callsign: str, category: int = 3) -> int:
    cs = (callsign.upper() + " " * 8)[:8]
    me = (4 << 51) | (category << 48)
    for i, ch in enumerate(cs):
        me |= (CHARSET.index(ch) if ch in CHARSET else 32) << (42 - 6 * i)
    return me


def me_velocity(gs_kt: float, track_deg: float, vrate_fpm: float = 0, gnss_baro_diff_ft: float = 100) -> int:
    vew = gs_kt * math.sin(math.radians(track_deg))
    vns = gs_kt * math.cos(math.radians(track_deg))
    dew, dns = (1 if vew < 0 else 0), (1 if vns < 0 else 0)
    vew_v, vns_v = min(int(round(abs(vew))) + 1, 1023), min(int(round(abs(vns))) + 1, 1023)
    svr = 1 if vrate_fpm < 0 else 0
    vr = min(int(round(abs(vrate_fpm) / 64)) + 1, 511)
    sdif = 1 if gnss_baro_diff_ft < 0 else 0
    dif = min(int(round(abs(gnss_baro_diff_ft) / 25)) + 1, 127)  # lets readsb derive alt_geom
    return ((19 << 51) | (1 << 48) | (dew << 42) | (vew_v << 32) | (dns << 31) | (vns_v << 21)
            | (svr << 19) | (vr << 10) | (sdif << 7) | dif)


def beast(frame: bytes, rssi: int = 160) -> bytes:
    ts = (int(time.time() * 12e6) & 0xFFFFFFFFFFFF).to_bytes(6, "big")
    body = ts + bytes([rssi]) + frame
    return b"\x1a\x33" + body.replace(b"\x1a", b"\x1a\x1a")


def self_test():
    # Known vector: DF17 ident KLM1023 (mode-s.org)
    assert df17(0x4840D6, me_ident("KLM1023", 0)).hex().upper() == "8D4840D6202CC371C32CE0576098"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=30004)
    ap.add_argument("--lat", type=float, default=-33.8568, help="centre latitude (default: the Sydney Opera House)")
    ap.add_argument("--lon", type=float, default=151.2153)
    ap.add_argument("-n", "--aircraft", type=int, default=3)
    ap.add_argument("--duration", type=float, default=60, help="seconds (0 = forever)")
    ap.add_argument("--rate", type=float, default=2.0, help="position messages per second per aircraft")
    ap.add_argument("--icao", default="", help="comma-separated ICAO hex list to use instead of random 7Cxxxx addresses")
    ap.add_argument("--callsign", default="", help="comma-separated callsigns matching --icao (default TESTnn)")
    args = ap.parse_args()
    self_test()

    rnd = random.Random(42)
    hexes = [int(h, 16) for h in args.icao.split(",") if h.strip()]
    calls = [c.strip() for c in args.callsign.split(",") if c.strip()]
    n = len(hexes) or args.aircraft
    fleet = []
    for i in range(n):
        fleet.append(dict(
            icao=hexes[i] if hexes else 0x7C0000 + rnd.randrange(0x10000),  # Australian ICAO block 7C....
            cs=calls[i] if i < len(calls) else f"TEST{i + 1:02d}",
            radius_km=10 + 8 * i, alt=8000 + 3000 * i, gs=250 + 20 * i,
            phase=rnd.uniform(0, 2 * math.pi), odd=0,
        ))
    sock = socket.create_connection((args.host, args.port), 5)
    last_ident = 0.0
    start = time.time()
    sent = 0
    try:
        while args.duration == 0 or time.time() - start < args.duration:
            t = time.time() - start
            for ac in fleet:
                omega = (ac["gs"] * 0.514444) / (ac["radius_km"] * 1000)  # rad/s
                ang = ac["phase"] + omega * t
                dlat = (ac["radius_km"] / 111.32) * math.cos(ang)
                dlon = (ac["radius_km"] / (111.32 * math.cos(math.radians(args.lat)))) * math.sin(ang)
                lat, lon = args.lat + dlat, args.lon + dlon
                track = (math.degrees(math.atan2(math.cos(ang), -math.sin(ang))) + 360) % 360
                sock.sendall(beast(df17(ac["icao"], me_position(lat, lon, ac["alt"], ac["odd"]))))
                ac["odd"] ^= 1
                sock.sendall(beast(df17(ac["icao"], me_velocity(ac["gs"], track))))
                sent += 2
                if time.time() - last_ident > 5:
                    sock.sendall(beast(df17(ac["icao"], me_ident(ac["cs"]))))
                    sent += 1
            if time.time() - last_ident > 5:
                last_ident = time.time()
            time.sleep(1.0 / args.rate)
    except KeyboardInterrupt:
        pass
    finally:
        sock.close()
    print(f"sent {sent} frames for {len(fleet)} aircraft")


if __name__ == "__main__":
    main()
