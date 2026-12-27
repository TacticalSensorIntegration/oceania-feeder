#!/usr/bin/env python3
"""The "existing receiver" of the Linux install tests (test only): serves Beast output to every
client that connects, like readsb's --net-bo-port, using sim/beast_sim.py's frames.

  receiver_sim.py --listen 127.0.0.1:30005 [--mode real|mlat|notime|idle|silent]
real: Mode S frames with a 12 MHz receiver timestamp; mlat: only MLAT results (timestamp
FF 00 4D 4C 41 xx); notime: timestamps of zero; idle: only heartbeats, as readsb sends
while it hears no aircraft; silent: accepts and sends nothing.
"""
import argparse
import math
import socket
import threading
import time

import beast_sim as bs

ICAOS = [0x7C1234, 0x7C5678, 0x7C9ABC]


def frame(raw: bytes, mode: str) -> bytes:
    if mode == "real":
        return bs.beast(raw)
    ts = bytes([0xFF, 0x00, 0x4D, 0x4C, 0x41, 0x00]) if mode == "mlat" else bytes(6)
    return b"\x1a\x33" + (ts + bytes([160]) + raw).replace(b"\x1a", b"\x1a\x1a")


def serve(conn, mode):
    start = time.time()
    try:
        while True:
            t = time.time() - start
            if mode == "idle":
                conn.sendall(b"\x1a1" + bytes(9))
            elif mode != "silent":
                for i, icao in enumerate(ICAOS):
                    ang = t / 60 + i
                    lat, lon = -33.9 + 0.2 * math.cos(ang), 151.2 + 0.2 * math.sin(ang)
                    conn.sendall(frame(bs.df17(icao, bs.me_position(lat, lon, 8000 + 1000 * i, int(t) % 2)), mode))
                    conn.sendall(frame(bs.df17(icao, bs.me_velocity(300, 90)), mode))
                    if int(t) % 5 == 0:
                        conn.sendall(frame(bs.df17(icao, bs.me_ident(f"TEST{i + 1:02d}")), mode))
            time.sleep(0.5)
    except OSError:
        pass
    finally:
        conn.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--listen", default="127.0.0.1:30005")
    ap.add_argument("--mode", default="real", choices=["real", "mlat", "notime", "idle", "silent"])
    a, _ = ap.parse_known_args()  # a real receiver's other options (--lat, --lon...) are ignored
    host, port = a.listen.rsplit(":", 1)
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind((host, int(port)))
    s.listen(8)
    while True:
        c, _ = s.accept()
        threading.Thread(target=serve, args=(c, a.mode), daemon=True).start()


if __name__ == "__main__":
    main()
