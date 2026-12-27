#!/usr/bin/env python3
"""A made-up Aerobits (aircraft) and dAISy (ships), each on a pseudo terminal, for test_tray.sh:
serial_sim.py <folder>. Links <folder>/aerobits and <folder>/daisy to the terminals and writes what happens to
<folder>/sim.log. Each only speaks, and only understands, at its own speed: at another one the bytes are garbage."""
import fcntl, os, pty, select, struct, sys, termios, threading, time, tty

DIR = sys.argv[1]
TCGETS2 = 0x802C542A   # Wine sets speeds as plain numbers, which termios.tcgetattr doesn't show
LOG = open(os.path.join(DIR, 'sim.log'), 'a', buffering=1)


class Port:
    def __init__(self, name, speed):
        self.name, self.speed = name, speed
        self.fd, slave = pty.openpty()          # the slave end stays open here, or reading fails while nobody has it
        self.slave = slave
        tty.setraw(slave)
        a = termios.tcgetattr(slave)
        a[4] = a[5] = termios.B50               # until someone opens it at a speed of theirs
        termios.tcsetattr(slave, termios.TCSANOW, a)
        self.seen = 50
        os.symlink(os.ttyname(slave), os.path.join(DIR, name))

    def right(self):
        now = struct.unpack('4I20B2I', fcntl.ioctl(self.slave, TCGETS2, bytes(44)))[-1]
        if now != self.seen:                    # what waited since before isn't there on a real port
            self.seen = now
            termios.tcflush(self.slave, termios.TCIFLUSH)
        return now == self.speed

    def send(self, data):
        if not self.right():
            data = bytes((b * 7 + 0x93) & 0xff | 0x80 for b in data)
        if select.select([], [self.fd], [], 0)[1]:   # nobody reads: drop it, as a wire does
            try: os.write(self.fd, data)
            except OSError: pass

    def read(self, wait):
        if not select.select([self.fd], [], [], wait)[0]: return b''
        data = os.read(self.fd, 1024)
        return data if self.right() else b''

    def log(self, words): LOG.write(f'{self.name}: {words}\n')


def beast(hexed):
    body = bytes(6) + b'\x40' + bytes.fromhex(hexed)
    return b'\x1a3' + body.replace(b'\x1a', b'\x1a\x1a')


def aerobits():
    """As new: a text table at 115200. AT+CONFIG=1 opens its settings, AT+CONFIG=0 uses them."""
    p = Port('aerobits', 115200)
    raw = config = False
    speed, line, last = 115200, b'', 0
    # KLM1023 (an often published recording): its name, and an even and an odd position
    plane = b''.join(map(beast, ['8D4840D6202CC371C32CE0576098', '8D40621D58C382D690C8AC2863A7', '8D40621D58C386435CC412692AD6']))
    while True:
        line += p.read(0.05)
        while b'\n' in line:
            one, line = line.split(b'\n', 1)
            one = one.decode('ascii', 'replace').strip()
            p.log(one)
            if one == 'AT+CONFIG=1': config, p.speed = True, 115200
            elif not config: continue
            elif one == 'AT+ADSB_RX_PROTOCOL_RAW=BEAST': raw = True
            elif one == 'AT+BAUDRATE=1': speed = 921600
            p.send(b'AT+OK\r\n')
            if one == 'AT+CONFIG=0':
                time.sleep(0.05)
                config, p.speed = False, speed
        if not config and time.time() - last > 0.5:
            last = time.time()
            p.send(plane if raw else b'#AS:0,0,12,1,A1B2\r\n#A:4840D6,0,,,38000,,,,,,F00D\r\n')


def nmea(payload):
    body = f'AIVDM,1,1,,A,{payload},0'
    x = 0
    for c in body.encode(): x ^= c
    return f'!{body}*{x:02X}\r\n'.encode()


def daisy():
    """A dAISy 2+: ships at 38400; Esc opens and leaves its menu, T and Enter send its test message."""
    p = Port('daisy', 38400)
    menu = b'\r\n--- dAISy v5.17 ---\r\nT - AIS test mode\r\nEsc - Return to AIS receive mode\r\n> '
    state, last = 'receive', 0
    while True:
        for c in p.read(0.05):
            if c == 0x1b:
                state = {'receive': 'menu', 'menu': 'receive', 'ask': 'menu', 'test': 'menu'}[state]
                p.send(menu if state == 'menu' else b'\r\nentering AIS receive mode\r\n')
            elif state == 'menu' and c in b'Tt':
                state = 'ask'
                p.send(b'\r\nEnter message, or Enter for default message: ')
            elif state == 'ask' and c == 13: state, last = 'test', 0
            else: continue
            p.log(state)
        every = {'receive': 1, 'test': 5}.get(state)
        if every and time.time() - last > every:
            last = time.time()
            p.send(nmea('15M67FC000G?ufbE`FepT@3n00Sa' if state == 'receive' else '403Ot`QuvFEfMo@7<0K?fL7028AU'))


for f in (aerobits, daisy): threading.Thread(target=f, daemon=True).start()
while os.getppid() != 1: time.sleep(1)
