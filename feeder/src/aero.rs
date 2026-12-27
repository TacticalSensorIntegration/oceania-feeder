//! `oceania-feeder aircraft`: ADS-B from a serial receiver (an Aerobits Aero Pro or TT-SC1, or any
//! receiver that sends Beast or `*hex;` Mode S messages over USB serial), served as Beast on
//! 127.0.0.1 for the feeder's readsb.
//!
//! The receiver passes on what it hears unchecked, so messages are checked here ([`Check`]) before
//! anything else sees them. An Aerobits comes set to a text table of aircraft instead of raw
//! messages: one that is seen sending that is set to Beast at 921600 baud, once (it keeps its
//! settings). Nothing is ever sent to a port that doesn't look like an Aerobits.
//!
//! Its messages carry no usable time, so they take no part in MLAT: their timestamp is sent as 0,
//! which [`crate::mlat`] leaves out.
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::ais;

/// Where the Beast output is served, on 127.0.0.1 only.
#[cfg(windows)]
pub const DEFAULT_LISTEN: u16 = 30106;
#[cfg(not(windows))]
pub const DEFAULT_LISTEN: u16 = 30606;

/// The speeds tried, the likeliest first: an Aerobits set up here (or the box's), one as new.
const SPEEDS: [u32; 3] = [921_600, 115_200, 3_000_000];
/// How long one speed is listened to. An Aerobits as new sends its statistics every second.
const LISTEN: Duration = Duration::from_millis(3500);
const REOPEN: Duration = Duration::from_secs(10);
const HEARTBEAT: Duration = Duration::from_secs(30);
/// How long an aircraft's address stays known, for messages that are only signed with it.
const KNOWN: Duration = Duration::from_secs(60);
const MAX_KNOWN: usize = 4096;
const MAX_CLIENTS: usize = 8;
const MAX_LINE: usize = 512;

// ------------------------------------------------------------------------------ messages

fn crc24(data: &[u8]) -> u32 {
    let mut c = 0u32;
    for &b in data {
        c ^= u32::from(b) << 16;
        for _ in 0..8 {
            c <<= 1;
            if c & 0x100_0000 != 0 {
                c ^= 0x1ff_f409;
            }
        }
    }
    c & 0xff_ffff
}

/// Decides which Mode S messages are real. DF17 and DF18 carry a full checksum, DF11 one with a
/// radar's code in its low 7 bits. The others are only signed with the aircraft's address, so they
/// pass while that aircraft has been heard with a full checksum in the last minute.
#[derive(Default)]
pub struct Check {
    known: HashMap<u32, Instant>,
}

impl Check {
    pub fn real(&mut self, m: &[u8], now: Instant) -> bool {
        let Some(&first) = m.first() else {
            return false;
        };
        let df = first >> 3;
        if m.len() != if df >= 16 { 14 } else { 7 } {
            return false;
        }
        let body = m.len() - 3;
        let sent = u32::from_be_bytes([0, m[body], m[body + 1], m[body + 2]]);
        let left = crc24(&m[..body]) ^ sent;
        let address = u32::from_be_bytes([0, m[1], m[2], m[3]]);
        match df {
            11 | 17 if left == 0 => {
                self.learn(address, now);
                true
            }
            18 => left == 0,
            // with a radar's code the checksum is 7 bits weaker, so the address must be known
            11 => left & !0x7f == 0 && self.knows(address, now),
            0 | 4 | 5 | 16 | 20 | 21 => self.knows(left, now),
            _ => false,
        }
    }
    fn knows(&self, address: u32, now: Instant) -> bool {
        self.known
            .get(&address)
            .is_some_and(|t| now.saturating_duration_since(*t) < KNOWN)
    }
    fn learn(&mut self, address: u32, now: Instant) {
        if address == 0 {
            return;
        }
        if self.known.len() >= MAX_KNOWN && !self.known.contains_key(&address) {
            self.known
                .retain(|_, t| now.saturating_duration_since(*t) < KNOWN);
            if self.known.len() >= MAX_KNOWN {
                return;
            }
        }
        self.known.insert(address, now);
    }
}

/// One Mode S message as a Beast frame, with no timestamp.
pub fn beast_frame(m: &[u8], signal: u8) -> Vec<u8> {
    let mut f = Vec::with_capacity(2 + 2 * (7 + m.len()));
    f.extend_from_slice(&[0x1a, if m.len() == 14 { b'3' } else { b'2' }]);
    for &b in [0u8; 6].iter().chain(&[signal]).chain(m) {
        f.push(b);
        if b == 0x1a {
            f.push(b);
        }
    }
    f
}

/// A Mode S message heard, not checked yet.
#[derive(Debug, PartialEq, Eq)]
pub struct Heard {
    pub message: Vec<u8>,
    pub signal: u8,
}

/// Finds Beast frames in a stream of bytes.
#[derive(Default)]
pub struct Beast {
    frame: Vec<u8>, // type, then unescaped: 6 time, 1 signal, message
    escape: bool,
}

impl Beast {
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Heard>) {
        for &c in bytes {
            if self.escape {
                self.escape = false;
                if c != 0x1a {
                    // a frame starts; what came before it was cut short
                    self.frame.clear();
                    if matches!(c, b'1'..=b'3') {
                        self.frame.push(c);
                    }
                    continue;
                }
            } else if c == 0x1a {
                self.escape = true;
                continue;
            }
            if self.frame.is_empty() {
                continue;
            }
            self.frame.push(c);
            let message = match self.frame[0] {
                b'1' => 2,
                b'2' => 7,
                _ => 14,
            };
            if self.frame.len() == 8 + message {
                if message > 2 {
                    out.push(Heard {
                        message: self.frame[8..].to_vec(),
                        signal: self.frame[7],
                    });
                }
                self.frame.clear();
            }
        }
    }
}

/// The Mode S message in a `*8D...;` line, whatever follows the `;`.
pub fn hex_line(line: &str) -> Option<Heard> {
    let hex = line.trim_start().strip_prefix('*')?.split_once(';')?.0;
    if !(hex.len() == 14 || hex.len() == 28) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let message = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<Result<_, _>>()
        .ok()?;
    Some(Heard { message, signal: 0 })
}

// ------------------------------------------------------------------------------ what a port sends

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Raw messages as Beast frames.
    Beast,
    /// Raw messages as `*hex;` lines.
    Hex,
    /// An Aerobits sending its own text (aircraft tables, statistics), not raw messages.
    Aerobits,
    /// Ships: AIS sentences.
    Ais,
}

/// What `bytes` are, or `None` if they are nothing known (or came at another speed). Raw messages
/// count only if one passes [`Check`], so noise at a wrong speed can't look like a receiver.
pub fn kind_of(bytes: &[u8]) -> Option<Kind> {
    let now = Instant::now();
    let mut heard = Vec::new();
    Beast::default().push(bytes, &mut heard);
    let mut check = Check::default();
    if heard.iter().any(|h| check.real(&h.message, now)) {
        return Some(Kind::Beast);
    }
    let text = String::from_utf8_lossy(bytes);
    // the first and last lines may be cut
    let lines: Vec<&str> = text.split(['\r', '\n']).map(str::trim).collect();
    if lines
        .iter()
        .filter_map(|l| hex_line(l))
        .any(|h| check.real(&h.message, now))
    {
        return Some(Kind::Hex);
    }
    if lines.iter().any(|l| ais::sentence(l).is_some()) {
        return Some(Kind::Ais);
    }
    lines
        .iter()
        .any(|l| is_aerobits_line(l))
        .then_some(Kind::Aerobits)
}

/// A line only an Aerobits sends: `#A:...,CRC` (aircraft), `#AS:...,CRC` (statistics), or its
/// words on starting.
fn is_aerobits_line(l: &str) -> bool {
    if l.starts_with("AT+RUN_START") || l.starts_with("AT+BOOTLOADER_START") {
        return true;
    }
    let Some(rest) = l.strip_prefix("#AS:").or_else(|| l.strip_prefix("#A:")) else {
        return false;
    };
    rest.is_ascii()
        && rest
            .rsplit_once(',')
            .is_some_and(|(_, crc)| crc.len() == 4 && crc.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn listen_for(p: &mut dyn serialport::SerialPort, time: Duration) -> std::io::Result<Vec<u8>> {
    let end = Instant::now() + time;
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while Instant::now() < end && got.len() < 256 * 1024 {
        match p.read(&mut buf) {
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        if kind_of(&got).is_some_and(|k| k != Kind::Aerobits) {
            break;
        }
    }
    Ok(got)
}

/// Listens to `port` at each speed a receiver may use, and says what it is and at which speed.
/// Only listens. `None`: nothing known heard, which a receiver under an empty sky also gives.
pub fn identify(port: &str, speeds: &[u32]) -> Result<Option<(Kind, u32)>, String> {
    let mut problem = None;
    let mut listened = false;
    for &baud in speeds {
        // not every adapter can do every speed: only a port no speed opens is a problem
        let mut p = match ais::open(port, baud, Duration::from_millis(200)) {
            Ok(p) => p,
            Err(e) => {
                problem.get_or_insert(format!("can't open {port} ({})", e.description));
                continue;
            }
        };
        listened = true;
        let got = listen_for(p.as_mut(), LISTEN).map_err(|e| format!("can't read {port} ({e})"))?;
        if let Some(k) = kind_of(&got) {
            return Ok(Some((k, baud)));
        }
    }
    match problem {
        Some(e) if !listened => Err(e),
        _ => Ok(None),
    }
}

/// All the speeds worth trying on a port nothing is known about: aircraft, then ships.
pub fn all_speeds() -> Vec<u32> {
    // the fastest last: few receivers use it, and few adapters can
    vec![SPEEDS[0], SPEEDS[1], ais::DEFAULT_BAUD, SPEEDS[2]]
}

// ------------------------------------------------------------------------------ setting an Aerobits

/// Sends one command and waits for the answer: `AT+OK`, or an error.
fn command(p: &mut dyn serialport::SerialPort, c: &str) -> Result<(), String> {
    p.write_all(format!("{c}\r\n").as_bytes())
        .and_then(|()| p.flush())
        .map_err(|e| e.to_string())?;
    let t = ais::read_until(p, 3, |t| answer(t).is_some());
    match answer(&t) {
        Some(true) => Ok(()),
        Some(false) => Err(format!("it refused {c}")),
        None => Err(format!("it didn't answer {c}")),
    }
}

/// The answer in what an Aerobits sent, once its line is complete.
fn answer(t: &str) -> Option<bool> {
    let end = t.rfind('\n')?;
    t[..end].lines().find_map(|l| match l.trim() {
        l if l.starts_with("AT+OK") => Some(true),
        l if l.starts_with("AT+ERROR") => Some(false),
        _ => None,
    })
}

/// Sets an Aerobits that sends its text table to raw Beast messages at 921600 baud. It answers at
/// 115200 baud while being set, and keeps the settings without power.
pub fn set_up(port: &str, baud: u32) -> Result<(), String> {
    let mut p = ais::open(port, baud, Duration::from_millis(200))
        .map_err(|e| format!("can't open {port} ({})", e.description))?;
    p.write_all(b"AT+CONFIG=1\r\n")
        .and_then(|()| p.flush())
        .map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_millis(500));
    p.set_baud_rate(115_200)
        .map_err(|e| e.description.clone())?;
    let _ = p.clear(serialport::ClearBuffer::Input);
    // again at its setting speed: answered whether or not it was in time for the first one
    let set = (|| {
        command(p.as_mut(), "AT+CONFIG=1")?;
        command(p.as_mut(), "AT+ADSB_RX_PROTOCOL_RAW=BEAST")?;
        command(p.as_mut(), "AT+ADSB_RX_PROTOCOL_DECODED=None")?;
        command(p.as_mut(), "AT+ADSB_STATISTICS=None")?;
        // not every model has this one
        let _ = command(p.as_mut(), "AT+SYSTEM_STATISTICS=None");
        command(p.as_mut(), "AT+BAUDRATE=1")
    })();
    // back to receiving, whatever happened
    let back = command(p.as_mut(), "AT+CONFIG=0");
    set.and(back)
}

// ------------------------------------------------------------------------------ the Beast output

/// The programs on this computer that read the Beast output (readsb).
#[derive(Clone, Default)]
pub struct Clients(Arc<Mutex<Vec<TcpStream>>>);

impl Clients {
    pub fn send(&self, bytes: &[u8]) {
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        c.retain_mut(|s| s.write_all(bytes).is_ok());
    }
    fn add(&self, s: TcpStream) {
        // one that stops reading is dropped, not waited for
        let _ = s.set_write_timeout(Some(Duration::from_millis(500)));
        let _ = s.set_nodelay(true);
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() >= MAX_CLIENTS {
            c.remove(0);
        }
        c.push(s);
    }
}

/// Serves on 127.0.0.1:`port` from its own thread. Returns the port (for 0, the one given).
pub fn serve(port: u16, clients: Clients) -> std::io::Result<u16> {
    let l = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
    let port = l.local_addr()?.port();
    let accept = clients.clone();
    std::thread::Builder::new()
        .name("aircraft-serve".into())
        .spawn(move || {
            for s in l.incoming() {
                match s {
                    Ok(s) => accept.add(s),
                    Err(_) => std::thread::sleep(Duration::from_millis(200)),
                }
            }
        })?;
    // readsb closes a connection that stays silent: an empty Beast message every 30 seconds
    std::thread::Builder::new()
        .name("aircraft-beat".into())
        .spawn(move || {
            loop {
                std::thread::sleep(HEARTBEAT);
                clients.send(&[0x1a, b'1', 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            }
        })?;
    Ok(port)
}

// ------------------------------------------------------------------------------ the reader

/// Checks what is heard and passes the real messages on.
pub struct Pass {
    clients: Clients,
    check: Check,
    beast: Beast,
    line: Vec<u8>,
    kind: Kind,
    pub passed: u64,
}

impl Pass {
    pub fn new(kind: Kind, clients: Clients) -> Self {
        Self {
            clients,
            check: Check::default(),
            beast: Beast::default(),
            line: Vec::new(),
            kind,
            passed: 0,
        }
    }
    pub fn push(&mut self, bytes: &[u8]) {
        let mut heard = Vec::new();
        if self.kind == Kind::Beast {
            self.beast.push(bytes, &mut heard);
        } else {
            for &c in bytes {
                if c == b'\n' || c == b'\r' {
                    heard.extend(std::str::from_utf8(&self.line).ok().and_then(hex_line));
                    self.line.clear();
                } else if self.line.len() < MAX_LINE {
                    self.line.push(c);
                }
            }
        }
        let now = Instant::now();
        let mut out = Vec::new();
        for h in heard {
            if self.check.real(&h.message, now) {
                out.extend(beast_frame(&h.message, h.signal));
                self.passed += 1;
            }
        }
        if !out.is_empty() {
            self.clients.send(&out);
        }
    }
}

/// Reads `port` for ever, opening it again when it goes.
pub fn read_port(port: &str, clients: &Clients) {
    let mut said = String::new();
    let mut say = |s: String| {
        if s != said {
            eprintln!("aircraft: {s}");
            said = s;
        }
    };
    let mut set_up_tries = 0;
    loop {
        match identify(port, &SPEEDS) {
            Err(e) => say(format!("{e}; trying every 10 s")),
            Ok(None) => say(format!(
                "{port} has sent nothing from a receiver yet; still listening"
            )),
            Ok(Some((Kind::Ais, _))) => say(format!(
                "{port} is an AIS receiver (ships), not an aircraft one; set it as the ships receiver"
            )),
            Ok(Some((Kind::Aerobits, baud))) if set_up_tries < 3 => {
                set_up_tries += 1;
                say(format!(
                    "an Aerobits receiver on {port}: setting it to raw messages"
                ));
                match set_up(port, baud) {
                    Ok(()) => say(format!("the Aerobits on {port} is set up")),
                    Err(e) => say(format!("the Aerobits on {port} could not be set up: {e}")),
                }
                continue;
            }
            Ok(Some((Kind::Aerobits, _))) => say(format!(
                "the Aerobits on {port} still sends no raw messages; set ADSB_RX_PROTOCOL_RAW to BEAST yourself"
            )),
            Ok(Some((kind, baud))) => {
                set_up_tries = 0;
                match ais::open(port, baud, Duration::from_secs(1)) {
                    Ok(mut p) => {
                        say(format!("reading {port} at {baud} baud"));
                        let mut pass = Pass::new(kind, clients.clone());
                        let mut buf = [0u8; 4096];
                        loop {
                            match p.read(&mut buf) {
                                Ok(n) => pass.push(&buf[..n]),
                                Err(e)
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::TimedOut
                                            | std::io::ErrorKind::Interrupted
                                    ) => {}
                                Err(_) => {
                                    say(format!("{port} went away; trying again every 10 s"));
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => say(format!("can't open {port} ({})", e.description)),
                }
            }
        }
        std::thread::sleep(REOPEN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // from the Aero Pro's manual, and one with an address known from it
    const LONG: &str = "8D4CA7E858B9838206BA422BBD7B";
    const DF17: &str = "8D4840D6202CC371C32CE0576098";

    fn bytes(hex: &str) -> Vec<u8> {
        hex_line(&format!("*{hex};")).unwrap().message
    }
    /// A short message (DF4, altitude) signed with `address`.
    fn signed(address: u32) -> Vec<u8> {
        let mut m = vec![0x20, 0x00, 0x17, 0x18];
        let c = crc24(&m) ^ address;
        m.extend_from_slice(&c.to_be_bytes()[1..]);
        m
    }

    #[test]
    fn real_messages_pass_and_damaged_ones_do_not() {
        let now = Instant::now();
        let mut c = Check::default();
        assert!(c.real(&bytes(DF17), now));
        for i in 0..14 {
            let mut bad = bytes(DF17);
            bad[i] ^= 0x04;
            assert!(!Check::default().real(&bad, now), "byte {i}");
        }
        assert!(!c.real(&bytes(DF17)[..7], now));
        assert!(!c.real(&[], now));
    }

    #[test]
    fn signed_messages_need_an_aircraft_heard_lately() {
        let now = Instant::now();
        let mut c = Check::default();
        assert!(!c.real(&signed(0x4840D6), now));
        assert!(c.real(&bytes(DF17), now));
        assert!(c.real(&signed(0x4840D6), now + Duration::from_secs(59)));
        assert!(!c.real(&signed(0x4840D7), now));
        assert!(!c.real(&signed(0x4840D6), now + Duration::from_secs(61)));
    }

    #[test]
    fn beast_frames_survive_escapes_pieces_and_junk() {
        let mut m = bytes(DF17);
        m[5] = 0x1a;
        let mut all = vec![0x55, 0x1a, b'3', 1, 2]; // junk, and a frame cut short
        all.extend(beast_frame(&m, 0x1a));
        all.extend([0x1a, b'1', 0, 0, 0, 0, 0, 0, 0, 0, 0]); // heartbeat
        all.extend(beast_frame(&signed(1), 7));
        for size in [1, 3, 1000] {
            let mut b = Beast::default();
            let mut out = Vec::new();
            for piece in all.chunks(size) {
                b.push(piece, &mut out);
            }
            assert_eq!(
                out,
                [
                    Heard {
                        message: m.clone(),
                        signal: 0x1a
                    },
                    Heard {
                        message: signed(1),
                        signal: 7
                    }
                ]
            );
        }
    }

    #[test]
    fn hex_lines() {
        let h = hex_line(&format!("*{LONG};(-71,4,75BCD15, 2B5792B49315)")).unwrap();
        assert_eq!(h.message.len(), 14);
        for bad in [
            "*7700;(995,167)",
            "*8D4C;",
            "8D4840D6202CC371C32CE0576098;",
            "*zz4840D6202CC371C32CE0576098;",
            "*",
            "",
        ] {
            assert!(hex_line(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn ports_are_told_apart_by_what_they_send() {
        let beast = beast_frame(&bytes(DF17), 9);
        assert_eq!(kind_of(&beast), Some(Kind::Beast));
        assert_eq!(
            kind_of(format!("*{DF17};(-70,3)\r\n").as_bytes()),
            Some(Kind::Hex)
        );
        assert_eq!(
            kind_of(b"AS:0\r\n#AS:0,1,,9E1F\r\n#AS:0,1"),
            Some(Kind::Aerobits)
        );
        assert_eq!(
            kind_of(b"!AIVDM,1,1,,B,15M67FC000G?ufbE`FepT@3n00Sa,0*5C\r\n"),
            Some(Kind::Ais)
        );
        // a GPS, a modem, noise, and messages that fail their check
        assert_eq!(kind_of(b"$GPGGA,,,,,,0,00,99.99,,,,,,*48\r\n"), None);
        assert_eq!(kind_of(b"OK\r\nAT+CGMI\r\n#AS: hello\r\n"), None);
        assert_eq!(
            kind_of(&(0..=255).cycle().take(5000).collect::<Vec<u8>>()),
            None
        );
        assert_eq!(kind_of(b"*8D4840D6202CC371C32CE0576099;\r\n"), None);
        assert_eq!(kind_of(b""), None);
    }

    #[test]
    fn answers_are_read_once_complete() {
        assert_eq!(answer("AT+OK"), None);
        assert_eq!(answer("#AS:0,1,,9E1F\r\nAT+OK\r\n"), Some(true));
        assert_eq!(answer("AT+ERROR (Unknown)\r\n"), Some(false));
        assert_eq!(answer("AT+CONFIG_START\r\n"), None);
    }

    #[test]
    fn readers_get_checked_messages_as_beast() {
        let clients = Clients::default();
        let port = serve(0, clients.clone()).unwrap();
        let mut r = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        r.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        while clients.0.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut p = Pass::new(Kind::Hex, clients);
        p.push(format!("*{DF17};(-70,3)\r\n*8D4840D6202CC371C32CE0576099;\r\n").as_bytes());
        assert_eq!(p.passed, 1);
        let want = beast_frame(&bytes(DF17), 0);
        let mut got = vec![0; want.len()];
        r.read_exact(&mut got).unwrap();
        assert_eq!(got, want);
    }
}
