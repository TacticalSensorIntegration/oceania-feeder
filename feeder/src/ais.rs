//! `oceania-feeder ais`: AIS from a serial receiver (a dAISy, or any receiver that sends NMEA
//! sentences over USB serial), or from a decoder's UDP datagrams on 127.0.0.1, to the feed
//! server's `/feed/ais`.
//!
//! The port is read as 8 data bits, no parity, 1 stop bit at `--baud` (38400, the dAISy's).
//! Only `!..VDM` and `!..VDO` sentences whose checksum is right are kept; they are posted as text,
//! one per line, every [`EVERY`]. While the server can't be reached they wait, at most
//! [`MAX_WAITING`], newest kept. A port that goes away (the receiver unplugged) is opened again
//! every [`REOPEN`].
use std::{
    collections::VecDeque,
    io::{Read, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::post::{self, Post, Timing};

pub const DEFAULT_BAUD: u32 = 38_400;
pub const EVERY: Duration = Duration::from_secs(5);
pub const MAX_WAITING: usize = 5000;
/// Bytes of sentences in one post at most (the server takes 1 MiB).
const MAX_POST: usize = 512 * 1024;
/// Longest line kept (a tag block and a sentence).
const MAX_LINE: usize = 600;
const REOPEN: Duration = Duration::from_secs(10);

/// The dAISy's built-in test message (its menu, T, Enter; dAISy 2+ firmware 5.13): a base station
/// that isn't there. It is never sent on, so a dAISy left in test mode feeds nothing made up.
pub const DAISY_TEST_PAYLOAD: &str = "403Ot`QuvFEfMo@7<0K?fL7028AU";

/// True for the dAISy's test message, whatever its tag block or channel.
pub fn is_daisy_test(sentence: &str) -> bool {
    let body = sentence.rsplit('\\').next().unwrap_or(sentence);
    body.split(',').nth(5) == Some(DAISY_TEST_PAYLOAD)
}

/// The sentence in `line` if it is an AIS sentence with a right checksum (a tag block before it
/// is kept), else `None`.
pub fn sentence(line: &str) -> Option<&str> {
    let line = line.trim_matches(['\r', '\n', ' ', '\0']);
    if line.len() > MAX_LINE || !line.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return None;
    }
    // a tag block (\...\) may come first
    let body = match line.strip_prefix('\\') {
        Some(rest) => &rest[rest.find('\\')? + 1..],
        None => line,
    };
    let b = body.as_bytes();
    if b.len() < 10 || b[0] != b'!' || !matches!(&body[3..6], "VDM" | "VDO") {
        return None;
    }
    let star = body.rfind('*')?;
    let want = u8::from_str_radix(body.get(star + 1..star + 3)?, 16).ok()?;
    if body.len() != star + 3 {
        return None;
    }
    let sum = b[1..star].iter().fold(0u8, |a, x| a ^ x);
    (sum == want).then_some(line)
}

/// Sentences waiting to be posted.
#[derive(Default, Clone)]
pub struct Queue(Arc<Mutex<VecDeque<String>>>);

impl Queue {
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<String>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn push(&self, s: String) {
        let mut q = self.lock();
        if q.len() >= MAX_WAITING {
            q.pop_front();
        }
        q.push_back(s);
    }
    /// The oldest sentences, up to `max_bytes` of them (at least one if any wait).
    fn take_up_to(&self, max_bytes: usize) -> Vec<String> {
        let mut q = self.lock();
        let mut out = Vec::new();
        let mut bytes = 0;
        while let Some(s) = q.front() {
            if !out.is_empty() && bytes + s.len() + 2 > max_bytes {
                break;
            }
            bytes += s.len() + 2;
            out.extend(q.pop_front());
        }
        out
    }
    fn put_back(&self, items: Vec<String>) {
        let mut q = self.lock();
        for s in items.into_iter().rev() {
            if q.len() >= MAX_WAITING {
                break;
            }
            q.push_front(s);
        }
    }
    pub fn len(&self) -> usize {
        self.lock().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl post::Queue for Queue {
    type Item = String;
    fn take(&self) -> Vec<String> {
        self.take_up_to(MAX_POST)
    }
    fn put_back(&self, items: Vec<String>) {
        self.put_back(items)
    }
    fn waiting(&self) -> bool {
        !self.is_empty()
    }
}

/// Splits bytes into lines and queues the AIS sentences among them.
#[derive(Default)]
pub struct Lines {
    line: Vec<u8>,
    junk: bool,
}

impl Lines {
    /// Returns how many sentences `bytes` completed.
    pub fn push(&mut self, bytes: &[u8], q: &Queue) -> usize {
        let mut n = 0;
        for &c in bytes {
            if c == b'\n' || c == b'\r' {
                if !self.junk
                    && let Ok(s) = std::str::from_utf8(&self.line)
                    && let Some(s) = sentence(s)
                    && !is_daisy_test(s)
                {
                    q.push(s.to_owned());
                    n += 1;
                }
                self.line.clear();
                self.junk = false;
            } else if self.line.len() < MAX_LINE {
                self.line.push(c);
            } else {
                self.junk = true; // too long to be a sentence: wait for the next line end
            }
        }
        n
    }
}

pub(crate) fn open(
    port: &str,
    baud: u32,
    timeout: Duration,
) -> serialport::Result<Box<dyn serialport::SerialPort>> {
    serialport::new(port, baud)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .timeout(timeout)
        .open()
}

/// Reads from `p` until `done` says the text so far is complete, or `secs` pass. Returns the text.
pub(crate) fn read_until(
    p: &mut dyn serialport::SerialPort,
    secs: u64,
    done: impl Fn(&str) -> bool,
) -> String {
    let end = std::time::Instant::now() + Duration::from_secs(secs);
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    while std::time::Instant::now() < end && got.len() < 64 * 1024 {
        if let Ok(n) = p.read(&mut buf) {
            got.extend_from_slice(&buf[..n]);
            if done(&String::from_utf8_lossy(&got)) {
                break;
            }
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

/// The dAISy's menu has been shown in full (it ends with its prompt).
fn is_menu(text: &str) -> bool {
    text.contains("Return to AIS receive mode") && text.trim_end().ends_with('>')
}

const RECEIVING: &str = "entering AIS receive mode";

/// The dAISy's test message is among the lines of `text`, whole.
fn has_test(text: &str) -> bool {
    text.lines().any(|l| sentence(l).is_some_and(is_daisy_test))
}

/// Checks a dAISy on `port`: opens its menu, has it send its test message, sees that message
/// arrive whole, and puts it back into receive mode (checked: no test message follows). Nothing is
/// sent to the server. The port must be free (the AIS service stopped). Returns the dAISy's
/// version line, or what went wrong.
pub fn test_daisy(port: &str, baud: u32) -> Result<String, String> {
    let mut p = open(port, baud, Duration::from_millis(200))
        .map_err(|e| format!("can't open {port} ({})", e.description))?;
    let _ = p.clear(serialport::ClearBuffer::Input);
    let esc =
        |p: &mut Box<dyn serialport::SerialPort>| p.write_all(b"\x1b").and_then(|_| p.flush());
    esc(&mut p).map_err(|e| format!("can't write to {port} ({e})"))?;
    let mut menu = read_until(p.as_mut(), 3, |t| is_menu(t) || t.contains(RECEIVING));
    if !is_menu(&menu) && menu.contains(RECEIVING) {
        // it was in its menu already, and Esc left it: open the menu again
        let _ = esc(&mut p);
        menu = read_until(p.as_mut(), 3, is_menu);
    }
    if !is_menu(&menu) {
        return Err(format!(
            "no dAISy menu on {port}: it is not a dAISy, or not at {baud} baud (a dAISy is 38400)"
        ));
    }
    let version = menu
        .lines()
        .find(|l| l.contains("dAISy v"))
        .unwrap_or("dAISy")
        .trim()
        .to_owned();
    let tested = (|| {
        p.write_all(b"T").map_err(|e| e.to_string())?;
        let ask = read_until(p.as_mut(), 3, |t| t.contains("default message"));
        if !ask.contains("default message") {
            return Err("the dAISy didn't offer its test message".to_owned());
        }
        p.write_all(b"\r").map_err(|e| e.to_string())?;
        let out = read_until(p.as_mut(), 12, has_test);
        if has_test(&out) {
            Ok(())
        } else if out.contains("!AIVDM") {
            Err(
                "the test message arrived damaged (wrong checksum): check the cable and the speed"
                    .to_owned(),
            )
        } else {
            Err("no test message arrived within 12 seconds".to_owned())
        }
    })();
    // Back to receive mode, whatever happened: Esc ends the test (back to the menu), Esc again
    // leaves the menu.
    let mut back = false;
    for _ in 0..3 {
        let _ = esc(&mut p);
        let t = read_until(p.as_mut(), 3, |t| is_menu(t) || t.contains(RECEIVING));
        if t.contains(RECEIVING) {
            back = true;
            break;
        }
    }
    if !back {
        return Err(format!(
            "the dAISy didn't go back to receive mode: unplug it and plug it in again (that always does){}",
            tested
                .err()
                .map(|e| format!("; also: {e}"))
                .unwrap_or_default()
        ));
    }
    // Test messages come every 5 seconds: none for 6 seconds means test mode has ended.
    if has_test(&read_until(p.as_mut(), 6, has_test)) {
        return Err(
            "the dAISy is still sending its test message: unplug it and plug it in again"
                .to_owned(),
        );
    }
    tested.map(|()| version)
}

/// Reads `port` for ever (on its own thread: serial reads block), opening it again when it goes.
pub fn read_port(port: String, baud: u32, q: Queue) {
    let mut said_missing = false;
    loop {
        let mut p = match open(&port, baud, Duration::from_secs(60)) {
            Ok(p) => p,
            Err(e) => {
                if !said_missing {
                    eprintln!(
                        "ais: can't open {port} ({}); trying every 10 s",
                        e.description
                    );
                    said_missing = true;
                }
                std::thread::sleep(REOPEN);
                continue;
            }
        };
        said_missing = false;
        eprintln!("ais: reading {port} at {baud} baud");
        let mut lines = Lines::default();
        let mut buf = [0u8; 1024];
        let mut heard = false;
        loop {
            match p.read(&mut buf) {
                Ok(n) => {
                    if lines.push(&buf[..n], &q) > 0 && !heard {
                        eprintln!("ais: the receiver is sending AIS sentences");
                        heard = true;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => {
                    eprintln!("ais: {port} went away; trying again every 10 s");
                    break;
                }
            }
        }
        std::thread::sleep(REOPEN);
    }
}

/// Where AIS-catcher, which decodes ships from an RTL-SDR dongle, sends its sentences: 127.0.0.1 only.
#[cfg(windows)]
pub const DEFAULT_UDP: u16 = 30162;
#[cfg(not(windows))]
pub const DEFAULT_UDP: u16 = 30662;

/// Takes AIS sentences from datagrams on 127.0.0.1:`port` for ever (on its own thread).
pub fn read_udp(s: std::net::UdpSocket, q: Queue) {
    let mut buf = [0u8; 65536];
    let mut heard = false;
    loop {
        match s.recv(&mut buf) {
            Ok(n) => {
                // a datagram holds whole lines; the last one may come without its line end
                let mut lines = Lines::default();
                let got = lines.push(&buf[..n], &q) + lines.push(b"\n", &q);
                if !heard && got > 0 {
                    eprintln!("ais: the dongle's decoder is sending AIS sentences");
                    heard = true;
                }
            }
            // Windows reports a sender that has gone this way; the socket stays good
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// The body of one post: the sentences, one per line.
fn body(lines: &[String]) -> String {
    let mut b = String::with_capacity(lines.iter().map(|s| s.len() + 2).sum());
    for s in lines {
        b.push_str(s);
        b.push_str("\r\n");
    }
    b
}

/// The posts to `/feed/ais`.
pub fn posts(queue: Queue) -> Post<Queue> {
    Post {
        name: "ais",
        what: "sentences",
        path: "/feed/ais",
        content_type: "text/plain; charset=us-ascii",
        queue,
        body,
        count_every: 10_000,
        timing: Timing::every(EVERY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "!AIVDM,1,1,,B,15M67FC000G?ufbE`FepT@3n00Sa,0*5C";

    #[test]
    fn the_daisy_test_message_is_never_queued() {
        let test = "!AIVDM,1,1,,B,403Ot`QuvFEfMo@7<0K?fL7028AU,0*60";
        assert_eq!(sentence(test), Some(test));
        assert!(is_daisy_test(test));
        assert!(is_daisy_test(&format!("\\s:dAISy,c:1700000000*00\\{test}")));
        assert!(!is_daisy_test(S));
        let q = Queue::default();
        let mut lines = Lines::default();
        let n = lines.push(format!("{test}\r\n{S}\r\n").as_bytes(), &q);
        assert_eq!(n, 1);
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn the_daisy_menu_is_recognised_once_complete() {
        let menu = "\r\ndAISy v5.13 - dAISy 2+ (5503)\r\nT\tOutput NMEA test messages\r\n\r\nESC\tReturn to AIS receive mode\r\n\r\n> ";
        assert!(is_menu(menu));
        assert!(!is_menu(&menu[..40]));
    }

    #[test]
    fn checks_the_sentence() {
        assert_eq!(sentence(S), Some(S));
        assert_eq!(sentence(&format!("{S}\r\n")), Some(S));
        let tagged = format!("\\s:dAISy,c:1700000000*00\\{S}");
        assert_eq!(sentence(&tagged), Some(tagged.as_str()));
        assert!(sentence("!BSVDO,1,1,,A,15M67FC000G?ufbE`FepT@3n00Sa,0*5C").is_none()); // wrong sum
        for bad in [
            "",
            "$GPGGA,1,2*00",
            "!AIVDM,1,1,,B,15M67FC000G?ufbE`FepT@3n00Sa,0*5D",
            "!AIVDM,1,1,,B,15M67FC000G?ufbE`FepT@3n00Sa,0",
            "!AIVDM,1,1,,B,15M67FC000G?ufbE`FepT@3n00Sa,0*5Cx",
            "!AIXXX,1,1,,B,15M67FC000G?ufbE`FepT@3n00Sa,0*5C",
            "\\unclosed tag block !AIVDM",
            "!AIVDM*",
        ] {
            assert!(sentence(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn lines_from_bytes_in_pieces() {
        let q = Queue::default();
        let mut l = Lines::default();
        let all = format!("noise\r\n{S}\r\n{S}\n$GPRMC,junk*00\r\n");
        let b = all.as_bytes();
        let mut n = 0;
        for chunk in b.chunks(7) {
            n += l.push(chunk, &q);
        }
        assert_eq!(n, 2);
        assert_eq!(q.len(), 2);
        // a line too long is dropped whole, and the next one still read
        let mut long = vec![b'!'; MAX_LINE + 50];
        long.extend_from_slice(format!("{S}\n{S}\n").as_bytes());
        assert_eq!(l.push(&long, &q), 1);
    }

    #[test]
    fn datagrams_are_read_as_lines() {
        let q = Queue::default();
        let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = s.local_addr().unwrap();
        let qq = q.clone();
        std::thread::spawn(move || read_udp(s, qq));
        let from = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        from.send_to(format!("{S}\r\n{S}\r\n").as_bytes(), to)
            .unwrap();
        from.send_to(S.as_bytes(), to).unwrap();
        from.send_to(b"\xff\xfe junk", to).unwrap();
        for _ in 0..500 {
            if q.len() == 3 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{} of 3 sentences arrived", q.len());
    }

    #[test]
    fn posts_are_cut_by_size_and_the_queue_keeps_the_newest() {
        let q = Queue::default();
        for _ in 0..MAX_WAITING + 10 {
            q.push(S.to_owned());
        }
        assert_eq!(q.len(), MAX_WAITING);
        let first = q.take_up_to(1000);
        assert_eq!(first.len(), 1000 / (S.len() + 2));
        assert!(body(&first).len() <= 1000);
        q.put_back(first);
        assert_eq!(q.len(), MAX_WAITING);
        assert_eq!(q.take_up_to(MAX_POST).len(), MAX_WAITING);
        assert!(q.take_up_to(MAX_POST).is_empty());
    }
}
