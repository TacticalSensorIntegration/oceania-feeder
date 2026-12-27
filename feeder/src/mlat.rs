//! Takes part in MLAT (`oceania-feeder mlat`): reads the receiver's Beast output and sends an MLAT server the
//! raw Mode S messages of the aircraft it asks for, with the receiver's own timestamps. The server works out
//! where an aircraft is from when several receivers heard the same message.
//!
//! This is the part of mlat-client 0.4.2 (https://github.com/wiedehopf/mlat-client, GPL-3.0-or-later,
//! copyright 2015 Oliver Jowett and others) that a feeder needs, rewritten: Beast input, the JSON protocol
//! over TCP with zlib. Not here: results sent back (the map shows them), UDP, other input formats.
//!
//! [`Reader`] finds the messages, [`Core`] decides what to send, [`run`] does the network.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress};
use rand::Rng;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    time::{MissedTickBehavior, interval, sleep, timeout},
};

use crate::log;

const NAME: &str = "mlat";

// ------------------------------------------------------------------------------ messages

/// The checksum of Mode S over all but the last 3 bytes, combined with those: 0 when the message is
/// whole, or the sender's address where that is mixed in.
fn residual(m: &[u8]) -> u32 {
    let (body, sent) = m.split_at(m.len() - 3);
    let mut c = 0u32;
    for &b in body {
        c ^= u32::from(b) << 16;
        for _ in 0..8 {
            c <<= 1;
            if c & 0x100_0000 != 0 {
                c ^= 0x1ff_f409;
            }
        }
    }
    (c & 0xff_ffff) ^ u24(sent)
}

fn u24(b: &[u8]) -> u32 {
    u32::from_be_bytes([0, b[0], b[1], b[2]])
}

/// Whether the 12-bit altitude field of an ADS-B position holds an altitude.
fn has_altitude(ac12: u32) -> bool {
    let f = (ac12 & 0x0fc0) << 1 | ac12 & 0x003f;
    if f & 0x0010 != 0 {
        return true; // in steps of 25 ft
    }
    // in steps of 100 ft, in Gillham code: only some of its patterns mean one
    if f & 0x1500 == 0 {
        return false;
    }
    let bits = |of: &[(u32, u32)]| {
        of.iter()
            .fold(0, |v, (bit, x)| if f & bit != 0 { v ^ x } else { v })
    };
    let mut h = bits(&[(0x1000, 7), (0x0400, 3), (0x0100, 1)]);
    if h & 5 != 0 {
        h ^= 5;
    }
    if h > 5 {
        return false;
    }
    let n = bits(&[
        (0x0004, 0xff),
        (0x0001, 0x7f),
        (0x0800, 0x3f),
        (0x0200, 0x1f),
        (0x0080, 0x0f),
        (0x0020, 0x07),
        (0x0008, 0x03),
        (0x0002, 0x01),
    ]);
    if n & 1 != 0 {
        h = 6 - h;
    }
    500 * n as i32 + 100 * h as i32 - 1300 >= -1200
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cpr {
    Even,
    Odd,
}

/// A Mode S message of a kind MLAT uses, with a right checksum where it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// When its first bit arrived, on the receiver's clock.
    pub time: u64,
    bytes: Vec<u8>,
    df: u8,
    address: u32,
    /// An airborne position: which half of one, and whether it is good enough to set clocks by (NUCp 6 or
    /// better, with an altitude).
    position: Option<(Cpr, bool)>,
}

impl Message {
    fn new(time: u64, bytes: &[u8]) -> Option<Message> {
        let df = bytes[0] >> 3;
        if bytes.len() != if df < 16 { 7 } else { 14 } {
            return None;
        }
        let left = residual(bytes);
        let mut position = None;
        let address = match df {
            0 | 4 | 5 | 16 | 20 | 21 => left,
            11 if left & !0x7f == 0 => u24(&bytes[1..]),
            17 if left == 0 => {
                let kind = bytes[4] >> 3;
                let nuc = match kind {
                    9..=18 => Some(18 - kind),
                    20 | 21 => Some(29 - kind),
                    _ => None,
                };
                if let Some(nuc) = nuc {
                    // zeros where the position should be
                    if bytes[7] == 0 && bytes[8] & 0x7f == 0 || bytes[9] == 0 && bytes[10] == 0 {
                        return None;
                    }
                    let altitude = u32::from(bytes[5]) << 4 | u32::from(bytes[6]) >> 4;
                    let odd = bytes[6] & 0x04 != 0;
                    let half = if odd { Cpr::Odd } else { Cpr::Even };
                    position = Some((half, nuc >= 6 && has_altitude(altitude)));
                }
                u24(&bytes[1..])
            }
            _ => return None,
        };
        Some(Message {
            time,
            bytes: bytes.to_vec(),
            df,
            address,
            position,
        })
    }
    fn hex(&self) -> String {
        self.bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

// ------------------------------------------------------------------------------ the Beast stream

/// The receiver's clock. Its status messages can switch it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    /// Counts at 12 MHz from any start: an RTL-SDR through readsb or dump1090.
    Free,
    /// A Radarcape's: nanoseconds since midnight, by GPS (`true`) or not.
    Nanos(bool),
}

impl Clock {
    fn frequency(self) -> u64 {
        match self {
            Clock::Free => 12_000_000,
            Clock::Nanos(_) => 1_000_000_000,
        }
    }
    fn mode(self) -> &'static str {
        match self {
            Clock::Free => "BEAST",
            Clock::Nanos(true) => "RADARCAPE",
            Clock::Nanos(false) => "RADARCAPE_EMULATED",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Message(Message),
    ClockChanged(Clock),
    /// The timestamps went somewhere else than the time did.
    Jump,
    /// Midnight, on a clock that starts again then.
    Midnight,
}

const NS: u64 = 1_000_000_000;
/// How readsb and others mark messages made up from MLAT results (and the ten after it: UAT and such).
const MADE_UP: std::ops::RangeInclusive<u64> = 0xFF00_4D4C_4154..=0xFF00_4D4C_415E;

/// Finds the messages in a Beast stream and watches that its clock runs evenly.
pub struct Reader {
    rest: Vec<u8>,
    clock: Clock,
    /// The latest timestamp, and this computer's time (s) then.
    last: u64,
    last_now: f64,
    outliers: u32,
    /// The Radarcape says its seconds are right (older ones are one ahead).
    utc_right: bool,
    pub received: u64,
}

impl Default for Reader {
    fn default() -> Reader {
        Reader {
            rest: Vec::new(),
            clock: Clock::Free,
            last: 0,
            last_now: 0.0,
            outliers: 0,
            utc_right: false,
            received: 0,
        }
    }
}

/// One frame at the start of `b`: its type, its bytes and how long it was. `Ok(None)`: not all here yet.
fn frame(b: &[u8]) -> Result<Option<(u8, Vec<u8>, usize)>, String> {
    let lost = || Err("this isn't a Beast stream, or bytes of it were lost".to_owned());
    let (Some(&start), Some(&kind)) = (b.first(), b.get(1)) else {
        return Ok(None);
    };
    let len = match kind {
        _ if start != 0x1a => return lost(),
        b'1' => 9,
        b'2' => 14,
        b'3' | b'4' | b'5' => 21,
        _ => return lost(),
    };
    let mut out = Vec::with_capacity(len);
    let mut at = 2;
    while out.len() < len {
        let Some(&c) = b.get(at) else {
            return Ok(None);
        };
        at += 1;
        if c == 0x1a {
            match b.get(at) {
                None => return Ok(None),
                Some(0x1a) => at += 1,
                Some(_) => return lost(),
            }
        }
        out.push(c);
    }
    Ok(Some((kind, out, at)))
}

impl Reader {
    /// Takes bytes in and gives what is in them to `out`. `now` is this computer's time in seconds from
    /// any start. After an error the connection has to be made anew, with a new `Reader`.
    pub fn push(
        &mut self,
        bytes: &[u8],
        now: f64,
        mut out: impl FnMut(Event),
    ) -> Result<(), String> {
        self.rest.extend_from_slice(bytes);
        let mut at = 0;
        let done = loop {
            match frame(&self.rest[at..]) {
                Ok(Some((kind, f, len))) => {
                    at += len;
                    self.take(kind, &f, now, &mut out);
                }
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        self.rest.drain(..at);
        done
    }

    fn take(&mut self, kind: u8, f: &[u8], now: f64, out: &mut impl FnMut(Event)) {
        match kind {
            b'2' | b'3' => {}
            b'4' => {
                self.status(&f[7..], out);
                return;
            }
            // Mode A/C has no address; a Radarcape's position isn't used
            _ => return,
        }
        self.received += 1;
        let raw = f[..6].iter().fold(0, |t, b| t << 8 | u64::from(*b));
        if MADE_UP.contains(&raw) {
            return;
        }
        let mut time = raw;
        if raw != 0 {
            time = self.start_of(kind, raw);
            let (day_end, day_start) = (86_340 * NS, 60 * NS);
            let nanos = self.clock != Clock::Free;
            if nanos && self.last >= day_end && time <= day_start {
                out(Event::Midnight);
            } else if !self.even(if nanos { time } else { raw }, now)
                && (nanos || self.outliers > 1)
            {
                out(Event::Jump);
            }
            self.advance(
                time,
                now,
                nanos && time >= day_end && self.last <= day_start,
            );
        }
        // none while the clock jumps, nor those that come late
        if self.outliers > 0 || self.last > time {
            return;
        }
        if let Some(m) = Message::new(time, &f[7..]) {
            out(Event::Message(m));
        }
    }

    /// When the message began. The timestamp is taken 768 ticks later at 12 MHz (8 us of preamble and 56 us of
    /// message), and at the end of the message on a Radarcape.
    fn start_of(&self, kind: u8, raw: u64) -> u64 {
        if self.clock == Clock::Free {
            return raw.saturating_sub(768);
        }
        let mut secs = raw >> 30;
        if !self.utc_right {
            secs = if secs == 0 { 86_399 } else { secs - 1 };
        }
        let t = (raw & 0x3fff_ffff) + secs * NS;
        let late = if kind == b'2' { 64_000 } else { 120_000 };
        if late <= t {
            t - late
        } else {
            t + 86_400 * NS - late
        }
    }

    /// The timestamps ran on as this computer's clock did, to 1.25 s.
    fn even(&mut self, time: u64, now: f64) -> bool {
        if self.last == 0 {
            return true;
        }
        let f = self.clock.frequency() as f64;
        let theirs = (time as f64 - self.last as f64) / f;
        if (theirs - (now - self.last_now)).abs() > 1.25 {
            self.outliers += 1;
            return false;
        }
        self.outliers = 0;
        true
    }

    fn advance(&mut self, time: u64, now: f64, yesterday: bool) {
        let back = self.last > time && self.last - time < 90 * self.clock.frequency();
        // one stray timestamp alone changes nothing
        if self.last != 0 && (back || yesterday || self.outliers == 1) {
            return;
        }
        (self.last, self.last_now) = (time, now);
    }

    /// A Radarcape's status message says which clock it uses.
    fn status(&mut self, f: &[u8], out: &mut impl FnMut(Event)) {
        self.utc_right = f[2] & 0x80 != 0;
        let clock = if f[0] & 0x10 == 0 {
            Clock::Free
        } else {
            Clock::Nanos(f[2] & 0x20 == 0)
        };
        if clock != self.clock {
            self.clock = clock;
            out(Event::ClockChanged(clock));
        }
    }
}

// ------------------------------------------------------------------------------ what to send

/// An ADS-B position both ways within this time: the aircraft says itself where it is.
const POSITION_AGE: f64 = 30.0;
const FORGET: f64 = 120.0;
const NEVER: f64 = f64::NEG_INFINITY;

struct Aircraft {
    messages: u64,
    last: f64,
    even: f64,
    odd: f64,
    even_message: Option<Message>,
    odd_message: Option<Message>,
    adsb: bool,
    positions: u32,
    counted_from: f64,
}

impl Aircraft {
    fn new(now: f64) -> Aircraft {
        Aircraft {
            messages: 0,
            last: NEVER,
            even: NEVER,
            odd: NEVER,
            even_message: None,
            odd_message: None,
            adsb: false,
            positions: 0,
            counted_from: now,
        }
    }
    fn judge(&mut self, now: f64) {
        self.adsb = now - self.even < POSITION_AGE && now - self.odd < POSITION_AGE;
    }
}

/// Which aircraft are heard, which the server wants, and what it is sent. Times are in seconds from any start.
#[derive(Default)]
pub struct Core {
    reader: Reader,
    aircraft: HashMap<u32, Aircraft>,
    /// Heard with a right checksum since the last [`Core::update`].
    seen: HashSet<u32>,
    wanted: HashSet<u32>,
    /// Those of `wanted` that didn't say where they are when it last changed: only their messages count.
    followed: HashSet<u32>,
    reported: HashSet<u32>,
    split_sync: bool,
    updated: f64,
    jumped: Option<f64>,
    /// Lines to send, without their line ends.
    pub lines: Vec<String>,
    pub sent: u64,
}

fn addresses(of: impl IntoIterator<Item = u32>) -> Vec<String> {
    let mut all: Vec<u32> = of.into_iter().collect();
    all.sort_unstable();
    all.into_iter().map(|a| format!("{a:06x}")).collect()
}

impl Core {
    /// `split_sync`: the server takes positions one by one rather than in pairs.
    pub fn new(split_sync: bool) -> Core {
        let mut c = Core {
            split_sync,
            ..Core::default()
        };
        c.say(json!({"rate_report": {}})); // there will be some
        c
    }

    fn say(&mut self, v: Value) {
        self.lines.push(v.to_string());
    }

    fn say_clock(&mut self, c: Clock) {
        self.say(json!({"clock_reset": {
            "reason": format!("Decoder mode changed to {}", c.mode()),
            "frequency": c.frequency(),
            "epoch": (c == Clock::Nanos(true)).then_some("utc_midnight"),
            "mode": c.mode(),
        }}));
    }

    pub fn input_connected(&mut self) {
        self.reader = Reader::default();
        self.seen.clear();
        self.say(json!({"input_connected": "connected"}));
        self.say_clock(Clock::Free);
    }

    pub fn input_lost(&mut self) {
        self.say(json!({"input_disconnected": "disconnected"}));
        self.aircraft.clear();
        let lost = addresses(std::mem::take(&mut self.reported));
        self.say(json!({ "lost": lost }));
    }

    pub fn input(&mut self, bytes: &[u8], now: f64) -> Result<(), String> {
        let mut events = Vec::new();
        let done = self.reader.push(bytes, now, |e| events.push(e));
        for e in events {
            match e {
                Event::Message(m) => self.message(m, now),
                Event::ClockChanged(c) => self.say_clock(c),
                Event::Midnight => {
                    self.say(json!({"clock_reset": {"reason": "Epoch rollover detected"}}))
                }
                Event::Jump => {
                    if self.jumped.is_none_or(|t| now > t + 0.5) {
                        self.jumped = Some(now);
                        self.say(json!({"clock_jump": true}));
                    }
                }
            }
        }
        done
    }

    fn message(&mut self, m: Message, now: f64) {
        let own_address = matches!(m.df, 11 | 17);
        if own_address {
            self.seen.insert(m.address);
        }
        if m.time == 0 || m.df != 17 && !self.followed.contains(&m.address) {
            return;
        }
        // the others' addresses are only right if the message is: they make no new aircraft
        if !own_address && !self.aircraft.contains_key(&m.address) {
            return;
        }
        let a = self
            .aircraft
            .entry(m.address)
            .or_insert_with(|| Aircraft::new(now));
        a.messages += 1;
        a.last = now;
        if a.messages < 10 {
            return; // maybe not a real aircraft
        }
        let wanted = self.wanted.contains(&m.address);
        if m.df != 17 {
            if wanted && !a.adsb {
                self.sent += 1;
                self.lines.push(format!(
                    r#"{{"mlat":{{"t":{},"m":"{}"}}}}"#,
                    m.time,
                    m.hex()
                ));
            }
            return;
        }
        self.position(m, wanted, now);
    }

    /// An ADS-B position: two of them, even and odd, let the server set this receiver's clock.
    fn position(&mut self, m: Message, wanted: bool, now: f64) {
        let Some(a) = self.aircraft.get_mut(&m.address) else {
            return;
        };
        let Some((kind, good)) = m.position else {
            return;
        };
        if !good {
            return; // no clock is set by it, nor by a pair it is half of
        }
        match kind {
            Cpr::Even => a.even_message = Some(m.clone()),
            Cpr::Odd => a.odd_message = Some(m.clone()),
        }
        let (Some(even), Some(odd)) = (&a.even_message, &a.odd_message) else {
            return;
        };
        if even.time.abs_diff(odd.time) > 5 * self.reader.clock.frequency() {
            return;
        }
        let line = if self.split_sync {
            format!(r#"{{"ssync":{{"t":{},"m":"{}"}}}}"#, m.time, m.hex())
        } else {
            format!(
                r#"{{"sync":{{"et":{},"em":"{}","ot":{},"om":"{}"}}}}"#,
                even.time,
                even.hex(),
                odd.time,
                odd.hex()
            )
        };
        a.positions += 1;
        match kind {
            Cpr::Even => a.even = now,
            Cpr::Odd => a.odd = now,
        }
        a.judge(now);
        if wanted {
            self.sent += 1;
            self.lines.push(line);
        }
    }

    /// Every 4.5 to 5.5 seconds: takes in who was heard and forgets who wasn't for two minutes.
    pub fn update(&mut self, now: f64) {
        for icao in std::mem::take(&mut self.seen) {
            let a = self
                .aircraft
                .entry(icao)
                .or_insert_with(|| Aircraft::new(now));
            if a.last <= self.updated {
                // heard, but its messages aren't followed
                a.messages += 1;
                a.last = now;
            }
            a.judge(now);
        }
        self.aircraft.retain(|_, a| now - a.last <= FORGET);
        self.updated = now;
        // one that lost its position (its GPS is jammed, say) needs MLAT from now on
        self.follow();
    }

    /// Every fourth update: tells the server who is here now, who no longer, and how often each gives its
    /// position.
    pub fn report(&mut self, now: f64) {
        let here: HashSet<u32> = self
            .aircraft
            .iter()
            .filter(|(_, a)| a.messages > 1)
            .map(|(i, _)| *i)
            .collect();
        let seen = addresses(here.difference(&self.reported).copied());
        let lost = addresses(self.reported.difference(&here).copied());
        self.reported = here;
        if !seen.is_empty() {
            self.say(json!({ "seen": seen }));
        }
        if !lost.is_empty() {
            self.say(json!({ "lost": lost }));
        }
        let mut rates = BTreeMap::new();
        for (i, a) in &mut self.aircraft {
            let time = now - a.counted_from;
            if time > 0.0 && a.positions > 0 {
                let rate = (f64::from(a.positions) / time * 100.0).round() / 100.0;
                rates.insert(format!("{i:06X}"), rate);
                (a.positions, a.counted_from) = (0, now);
            }
        }
        if !rates.is_empty() {
            self.say(json!({ "rate_report": rates }));
        }
    }

    /// The server wants these aircraft, or no longer.
    pub fn want(&mut self, icaos: &[u32], yes: bool) {
        for i in icaos {
            if yes {
                self.wanted.insert(*i);
            } else {
                self.wanted.remove(i);
            }
        }
        self.follow();
    }

    /// The wanted aircraft that don't say where they are: what else they send is needed.
    fn follow(&mut self) {
        let says_where = |i: &u32| self.aircraft.get(i).is_some_and(|a| a.adsb);
        self.followed = self
            .wanted
            .iter()
            .copied()
            .filter(|i| !says_where(i))
            .collect();
    }

    /// Of the aircraft here, with and without ADS-B positions: (wanted, all).
    fn counts(&self) -> [(usize, usize); 2] {
        [false, true].map(|adsb| {
            let of = || {
                self.aircraft
                    .iter()
                    .filter(move |(_, a)| a.messages > 1 && a.adsb == adsb)
            };
            (
                of().filter(|(i, _)| self.wanted.contains(i)).count(),
                of().count(),
            )
        })
    }
}

// ------------------------------------------------------------------------------ the connection's packing

/// How lines go to the server: as they are, or in packets of a 2-byte length and zlib data, whose last 4
/// bytes, always the same, are left out.
pub enum Pack {
    Plain,
    Zlib(Box<Compress>),
}

const TAIL: [u8; 4] = [0, 0, 0xff, 0xff];

impl Pack {
    pub fn zlib() -> Pack {
        Pack::Zlib(Box::new(Compress::new(Compression::fast(), true)))
    }
    pub fn pack(&mut self, lines: &mut Vec<String>, out: &mut Vec<u8>) {
        if lines.is_empty() {
            return;
        }
        let mut text = Vec::new();
        for l in lines.drain(..) {
            text.extend_from_slice(l.as_bytes());
            text.push(b'\n');
        }
        let Pack::Zlib(z) = self else {
            out.extend_from_slice(&text);
            return;
        };
        for part in text.chunks(32 * 1024) {
            let mut packed = Vec::with_capacity(part.len() + 1024);
            let from = z.total_in();
            loop {
                // memory only: this can't fail
                let done = (z.total_in() - from) as usize;
                let _ = z.compress_vec(&part[done..], &mut packed, FlushCompress::Sync);
                let all = z.total_in() - from == part.len() as u64;
                if all && packed.len() < packed.capacity() {
                    break;
                }
                packed.reserve(1024);
            }
            if packed.ends_with(&TAIL) {
                packed.truncate(packed.len() - TAIL.len());
            }
            out.extend_from_slice(&(packed.len() as u16).to_be_bytes());
            out.extend_from_slice(&packed);
        }
    }
}

/// The server's lines out of its bytes.
pub struct Unpack {
    zlib: Option<Decompress>,
    raw: Vec<u8>,
    text: Vec<u8>,
}

/// More than the server ever has to say at once.
const MOST: usize = 4 * 1024 * 1024;

impl Unpack {
    pub fn new(zlib: bool) -> Unpack {
        Unpack {
            zlib: zlib.then(|| Decompress::new(true)),
            raw: Vec::new(),
            text: Vec::new(),
        }
    }
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Value>, String> {
        match &mut self.zlib {
            None => self.text.extend_from_slice(bytes),
            Some(z) => {
                self.raw.extend_from_slice(bytes);
                while let Some(len) = self
                    .raw
                    .first_chunk()
                    .map(|l| u16::from_be_bytes(*l) as usize)
                {
                    if self.raw.len() < 2 + len {
                        break;
                    }
                    let mut packet: Vec<u8> = self.raw.drain(..2 + len).skip(2).collect();
                    packet.extend_from_slice(&TAIL);
                    let from = z.total_in();
                    loop {
                        // it may stop before the end of the packet, whether or not there is room
                        self.text.reserve(8192);
                        let before = (z.total_in(), self.text.len());
                        let done = (before.0 - from) as usize;
                        z.decompress_vec(&packet[done..], &mut self.text, FlushDecompress::Sync)
                            .map_err(|e| format!("the server's data is damaged ({e})"))?;
                        let all = z.total_in() - from == packet.len() as u64;
                        if !all && before == (z.total_in(), self.text.len()) {
                            return Err("the server's data ended early".into());
                        }
                        if all && self.text.len() < self.text.capacity() {
                            break;
                        }
                        if self.text.len() > MOST {
                            return Err("the server sent too much at once".into());
                        }
                    }
                }
            }
        }
        let Some(end) = self.text.iter().rposition(|b| *b == b'\n') else {
            if self.text.len() > MOST {
                return Err("the server sent too much at once".into());
            }
            return Ok(Vec::new());
        };
        let lines: Vec<u8> = self.text.drain(..=end).collect();
        lines
            .split(|b| *b == b'\n')
            .filter(|l| !l.trim_ascii().is_empty())
            .map(|l| {
                serde_json::from_slice(l).map_err(|_| "the server's answer isn't JSON".to_owned())
            })
            .collect()
    }
}

// ------------------------------------------------------------------------------ the network

pub struct Options {
    /// Where the receiver's Beast output is, and the MLAT server: `HOST:PORT`.
    pub input: String,
    pub server: String,
    pub user: String,
    pub uuid: String,
    pub lat: f64,
    pub lon: f64,
    /// Metres above the ellipsoid.
    pub alt: f64,
    /// Where the server's view of this receiver is written.
    pub stats: Option<PathBuf>,
    pub log_every: Duration,
}

/// Nothing at all from the server for this long: the connection is dead.
const SERVER_SILENT: Duration = Duration::from_secs(60);
const INPUT_SILENT: Duration = Duration::from_secs(150);
const CONNECT: Duration = Duration::from_secs(15);
/// Seconds before the server is tried again, unless it says when (`reconnect_in`).
const AGAIN: f64 = 10.0;
/// More bytes than this waiting to go out: the connection is too slow to be of use.
const UNSENT: usize = 64 * 1024;

/// The wait before the next try, counted from when the last one ended. After a new link, whatever keeps this
/// program running starts it again with the new ID: coming back sooner, with the old one, would be refused.
async fn pause(again: f64) {
    let more = 2.0 * rand::rng().random::<f64>();
    sleep(Duration::from_secs_f64(again + more)).await;
}

async fn connect(to: &str) -> Result<TcpStream, String> {
    match timeout(CONNECT, TcpStream::connect(to)).await {
        Ok(Ok(s)) => {
            let _ = s.set_nodelay(true);
            Ok(s)
        }
        Ok(Err(e)) => Err(format!("can't connect to {to} ({e})")),
        Err(_) => Err(format!("can't connect to {to} (no answer)")),
    }
}

/// Takes part for as long as the process runs.
pub async fn run(o: Options) {
    loop {
        let mut again = AGAIN;
        if let Err(e) = session(&o, &mut again).await {
            log::problem(NAME, &format!("{NAME}: {e}; trying again"));
        }
        pause(again).await;
    }
}

fn hello(o: &Options) -> Vec<u8> {
    let v = json!({
        "version": 3,
        "client_version": format!("oceania-feeder {}", env!("CARGO_PKG_VERSION")),
        "compress": ["none", "zlib", "zlib2"],
        "selective_traffic": true,
        "heartbeat": true,
        "return_results": false,
        "udp_transport": false,
        "return_result_format": "ecef",
        "return_stats": true,
        "uuid": o.uuid,
        "user": o.user,
        "lat": o.lat,
        "lon": o.lon,
        "alt": o.alt,
        "privacy": false,
        // an RTL-SDR's clock: "beast" would claim a far steadier one
        "clock_type": "dump1090",
        "clock_frequency": Clock::Free.frequency(),
        "clock_epoch": null,
    });
    format!("{v}\n").into_bytes()
}

enum Input {
    Connected,
    Data(Vec<u8>),
    Lost,
}

/// Stops the task when the session is over.
struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reads the receiver's Beast output, again and again.
fn read_input(from: String, wait: bool) -> (Task, mpsc::Receiver<Input>) {
    let (tx, rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        if wait {
            pause(2.0).await;
        }
        loop {
            let why = match connect(&from).await {
                Err(e) => e,
                Ok(mut s) => {
                    // binary, every message, checksums on, no Mode A/C
                    let _ = s.write_all(b"\x1a1C\x1a1d\x1a1f\x1a1j").await;
                    if tx.send(Input::Connected).await.is_err() {
                        return;
                    }
                    let mut b = vec![0; 16 * 1024];
                    let why = loop {
                        match timeout(INPUT_SILENT, s.read(&mut b)).await {
                            Ok(Ok(0)) => break "it closed the connection".to_owned(),
                            Ok(Ok(n)) => {
                                if tx.send(Input::Data(b[..n].to_vec())).await.is_err() {
                                    return;
                                }
                            }
                            Ok(Err(e)) => break e.to_string(),
                            Err(_) => break "nothing came from it".to_owned(),
                        }
                    };
                    if tx.send(Input::Lost).await.is_err() {
                        return;
                    }
                    format!("lost the receiver at {from} ({why})")
                }
            };
            log::problem("mlat input", &format!("{NAME}: {why}; trying again"));
            pause(5.0).await; // it is near, and may only have been restarted
        }
    });
    (Task(task), rx)
}

/// One connection to the server, until it ends.
async fn session(o: &Options, again: &mut f64) -> Result<(), String> {
    let mut server = connect(&o.server).await?;
    server
        .write_all(&hello(o))
        .await
        .map_err(|e| format!("lost the server ({e})"))?;
    let (answer, early) = timeout(SERVER_SILENT, first_line(&mut server))
        .await
        .map_err(|_| "the server doesn't answer".to_owned())??;
    if let Some(s) = answer["reconnect_in"].as_f64() {
        *again = s.clamp(1.0, 3600.0);
    }
    if let Some(why) = answer.get("deny") {
        let why = why.as_array().map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        });
        return Err(format!(
            "the server refuses this receiver: {}",
            why.unwrap_or_default()
        ));
    }
    let (mut pack, mut unpack) = match answer["compress"].as_str() {
        Some("none") => (Pack::Plain, Unpack::new(false)),
        Some("zlib") => (Pack::zlib(), Unpack::new(false)),
        Some("zlib2") => (Pack::zlib(), Unpack::new(true)),
        c => return Err(format!("the server wants an unknown packing ({c:?})")),
    };
    log::info(&format!("{NAME}: connected to the server at {}", o.server));

    let mut core = Core::new(answer["split_sync"].as_bool().unwrap_or(false));
    let mut stats = Stats::new(o);
    let start = Instant::now();
    let now = || start.elapsed().as_secs_f64();
    // `_task` is only held: dropping it stops the reader
    let (mut _task, mut input) = read_input(o.input.clone(), false);
    let mut connected = false;
    let (mut unsent, mut b) = (Vec::new(), vec![0; 16 * 1024]);
    let mut heard = Instant::now();
    let mut tick = interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut next_update = 0.0;
    let mut updates = 4.0 * rand::rng().random::<f64>();
    let mut next_heartbeat = 120.0;
    let mut next_log = 60.0;
    let (mut read, mut write) = server.split();
    let mut requests = unpack.push(&early)?;
    loop {
        for r in requests.drain(..) {
            if let Some(list) = r.get("start_sending").or_else(|| r.get("stop_sending")) {
                let icaos: Vec<u32> = list
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| u32::from_str_radix(v.as_str()?, 16).ok())
                    .collect();
                core.want(&icaos, r.get("start_sending").is_some());
            } else if let Some(s) = r.get("stats") {
                stats.take(s);
            }
        }
        tokio::select! {
            r = read.read(&mut b) => match r {
                Ok(n) if n > 0 => {
                    heard = Instant::now();
                    requests = unpack.push(&b[..n])?;
                }
                Ok(_) => return Err("the server closed the connection".into()),
                Err(e) => return Err(format!("lost the server ({e})")),
            },
            w = write.write(&unsent), if !unsent.is_empty() => match w {
                Ok(n) => { unsent.drain(..n); }
                Err(e) => return Err(format!("lost the server ({e})")),
            },
            i = input.recv() => match i {
                Some(Input::Connected) => {
                    log::info(&format!("{NAME}: reading the receiver at {}", o.input));
                    connected = true;
                    core.input_connected();
                }
                Some(Input::Data(d)) => if let Err(e) = core.input(&d, now()) {
                    log::problem("mlat input", &format!("{NAME}: {e}; connecting to it again"));
                    core.input_lost();
                    connected = false;
                    (_task, input) = read_input(o.input.clone(), true);
                },
                Some(Input::Lost) => {
                    connected = false;
                    core.input_lost();
                }
                None => return Err("the receiver's reader stopped".into()),
            },
            _ = tick.tick() => {
                if heard.elapsed() > SERVER_SILENT {
                    return Err("nothing came from the server for a minute".into());
                }
                let t = now();
                if t >= next_update {
                    next_update = t + 4.5 + rand::rng().random::<f64>();
                    core.update(t);
                    updates += 1.0;
                    if updates >= 4.0 {
                        updates = 0.0;
                        core.report(t);
                    }
                }
                if t >= next_heartbeat {
                    next_heartbeat = t + 120.0;
                    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                    core.say(json!({"heartbeat": {"client_time": time.as_millis() as f64 / 1000.0}}));
                }
                if t >= next_log {
                    next_log = t + o.log_every.as_secs_f64();
                    log::info(&stats.words(&core, connected, t));
                }
                pack.pack(&mut core.lines, &mut unsent);
                if unsent.len() > UNSENT {
                    return Err("the connection to the server is too slow".into());
                }
            }
        }
    }
}

/// The server's answer to [`hello`], and what came with it.
async fn first_line(s: &mut TcpStream) -> Result<(Value, Vec<u8>), String> {
    let mut got = Vec::new();
    let mut b = [0; 4096];
    loop {
        if let Some(end) = got.iter().position(|c| *c == b'\n') {
            let early = got.split_off(end + 1);
            return serde_json::from_slice(&got)
                .map(|v| (v, early))
                .map_err(|_| "the server's answer isn't JSON".into());
        }
        match s.read(&mut b).await {
            Ok(n) if n > 0 && got.len() < 64 * 1024 => got.extend_from_slice(&b[..n]),
            Ok(_) => return Err("the server closed the connection".into()),
            Err(e) => return Err(format!("lost the server ({e})")),
        }
    }
}

/// How the server sees this receiver, kept in a file, and the line for the log.
struct Stats<'a> {
    file: Option<&'a PathBuf>,
    /// The last hour: when, and 1 in step with others, 0 with none near, -1 out of step.
    states: Vec<(u64, i8)>,
    last_bad: i64,
    peers: Option<u64>,
    counted: (f64, u64, u64),
}

impl<'a> Stats<'a> {
    fn new(o: &'a Options) -> Stats<'a> {
        Stats {
            file: o.stats.as_ref(),
            states: Vec::new(),
            last_bad: -1,
            peers: None,
            counted: (0.0, 0, 0),
        }
    }

    fn take(&mut self, s: &Value) {
        let Some(s) = s.as_object() else {
            return;
        };
        let now = crate::status::unix_now();
        let number = |k| s.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let state = if number("bad_sync_timeout") > 0.0 {
            self.last_bad = now as i64;
            -1
        } else {
            i8::from(number("peer_count") > 0.0)
        };
        self.peers = Some(number("peer_count") as u64);
        self.states.push((now, state));
        self.states.retain(|(t, _)| now.saturating_sub(*t) <= 3600);
        let share = |of| {
            let n = self.states.iter().filter(|(_, s)| *s == of).count();
            (n as f64 / self.states.len() as f64 * 100.0).round() as u64
        };
        let mut s = s.clone();
        s.insert("now".into(), now.into());
        s.insert("good_sync_percentage_last_hour".into(), share(1).into());
        s.insert("bad_sync_percentage_last_hour".into(), share(-1).into());
        s.insert("last_bad_sync".into(), self.last_bad.into());
        if let Some(f) = self.file {
            let new = f.with_extension("tmp");
            let text = format!("{:#}\n", Value::Object(s));
            if let Err(e) = std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, f)) {
                log::problem(
                    "mlat stats",
                    &format!("{NAME}: can't write {} ({e})", f.display()),
                );
            }
        }
    }

    fn words(&mut self, core: &Core, connected: bool, now: f64) -> String {
        let time = (now - self.counted.0).max(1.0);
        let received = core.reader.received.saturating_sub(self.counted.1) as f64 / time;
        let sent = core.sent.saturating_sub(self.counted.2) as f64 / time;
        self.counted = (now, core.reader.received, core.sent);
        if !connected {
            return format!("{NAME}: server connected, but no data from the receiver");
        }
        let [(m, all_m), (a, all_a)] = core.counts();
        let peers = self.peers.map_or(String::new(), |p| {
            format!(", in step with {p} other receivers")
        });
        format!(
            "{NAME}: server connected{peers}; {received:.0} messages/s, {sent:.1} sent; \
             aircraft used: {m} of {all_m} without a position of their own, {a} of {all_a} with"
        )
    }
}
