#!/usr/bin/env python3
"""A made-up Aerobits Aero Pro on a virtual serial port, for tests: aero_sim.py LINK [new|beast|hex|deaf].

Makes LINK point to the port. As new, it sends its statistics line every second and no raw messages, until it is set to
BEAST with AT+ commands; every command is written to standard output. The aircraft is made up, over the Sydney Opera
House, and half of what it sends is damaged on purpose."""
import math
import os
import pty
import select
import sys
import time
import tty

GEN = 0x1FFF409


def crc(data):
    c = 0
    for b in data:
        c ^= b << 16
        for _ in range(8):
            c <<= 1
            if c & 0x1000000:
                c ^= GEN
    return c & 0xFFFFFF


def df17(icao, me):
    m = bytes([0x8D]) + icao.to_bytes(3, "big") + me
    return m + crc(m).to_bytes(3, "big")


def cpr(lat, lon, odd):
    """Airborne position, 12 bits of altitude for 3000 ft."""
    def nl(x):
        return math.floor(2 * math.pi / math.acos(1 - (1 - math.cos(math.pi / 30)) / math.cos(math.radians(x)) ** 2))

    dlat = 360 / (60 - odd)
    yz = math.floor(2**17 * ((lat % dlat) / dlat) + 0.5)
    rlat = dlat * (yz / 2**17 + math.floor(lat / dlat))
    dlon = 360 / max(nl(rlat) - odd, 1)
    xz = math.floor(2**17 * ((lon % dlon) / dlon) + 0.5)
    n = (3000 + 1000) // 25
    alt = ((n & 0x7F0) << 1) | 0x10 | (n & 0xF)
    return ((11 << 51) | (alt << 36) | (odd << 34) | ((yz % 2**17) << 17) | (xz % 2**17)).to_bytes(7, "big")


def beast(m):
    body = bytes(6) + bytes([0]) + m
    return b"\x1a" + (b"3" if len(m) == 14 else b"2") + body.replace(b"\x1a", b"\x1a\x1a")


link, mode = sys.argv[1], (sys.argv[2] if len(sys.argv) > 2 else "new")
master, slave = pty.openpty()
tty.setraw(slave)
tty.setraw(master)
if os.path.islink(link):
    os.unlink(link)
os.symlink(os.ttyname(slave), link)
# like a real port, open only in the program that reads it (the installer leaves a port in use alone)
os.close(slave)
os.set_blocking(master, False)
port = select.poll()
port.register(master, select.POLLIN)
settings = {"RAW": "BEAST" if mode == "beast" else "HEX" if mode == "hex" else "None", "STATS": mode == "new"}
config, line, n, last = False, b"", 0, 0.0
while True:
    events = dict(port.poll(100)).get(master, 0)
    if events & select.POLLHUP:  # nobody has it open
        time.sleep(0.1)
        continue
    if events & select.POLLIN:
        try:
            line += os.read(master, 4096)
        except OSError:
            continue
        while b"\n" in line:
            cmd, line = line.split(b"\n", 1)
            cmd = cmd.strip().decode("ascii", "replace")
            print(cmd, flush=True)
            if mode == "deaf":
                continue
            if cmd == "AT+CONFIG=1":
                config = True
            elif not config:
                continue
            elif cmd == "AT+CONFIG=0":
                config = False
            elif cmd.startswith("AT+ADSB_RX_PROTOCOL_RAW="):
                settings["RAW"] = cmd.split("=")[1]
            elif cmd == "AT+ADSB_STATISTICS=None":
                settings["STATS"] = False
            elif cmd == "AT+SYSTEM_STATISTICS=None":
                os.write(master, b"AT+ERROR (Unknown setting)\r\n")
                continue
            os.write(master, b"AT+OK\r\n")
    if config or time.time() - last < 0.5:
        continue
    last, n = time.time(), n + 1
    out = b""
    if settings["STATS"] and n % 2:
        out += b"#AS:0,1,,9E1F\r\n"
    good = df17(0x7C1234, cpr(-33.8568, 151.2153, n % 2))
    bad = bytes([good[0], good[1], good[2], good[3] ^ 0x11]) + good[4:]
    for m in (good, bad):
        if settings["RAW"] == "BEAST":
            out += beast(m)
        elif settings["RAW"] == "HEX":
            out += b"*" + m.hex().upper().encode() + b";(-70,3)\r\n"
    try:
        os.write(master, out)
    except OSError:
        pass
