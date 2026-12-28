//! MLAT (`mlat`): what is read from a Beast stream, what is sent for it, and the connection to the server.
//! Compared with mlat-client 0.4.2 on recordings, message by message, when it was written.

use oceania_mlat::{Core, Event, Options, Pack, Reader, Unpack, run};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

// Often published recordings: two halves of a position of 40621D, and answers of 40621D and others.
const EVEN: &str = "8D40621D58C382D690C8AC2863A7";
const ODD: &str = "8D40621D58C386435CC412692AD6";
const NAME: &str = "8D4840D6202CC371C32CE0576098";
/// The same aircraft's altitude: its address is in the checksum.
const ALTITUDE: &str = "20001838CA3804";

async fn wait_until(secs: u64, what: &str, done: impl Fn() -> bool) {
    for _ in 0..secs * 50 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no {what} after {secs} s");
}

const HZ: u64 = 12_000_000;

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn frame(time: u64, hex: &str) -> Vec<u8> {
    let m = bytes(hex);
    let mut f = vec![0x1a, if m.len() == 7 { b'2' } else { b'3' }];
    for b in time.to_be_bytes()[2..].iter().chain(&[0x40]).chain(&m) {
        f.push(*b);
        if *b == 0x1a {
            f.push(*b);
        }
    }
    f
}

fn checksum(body: &[u8]) -> u32 {
    let mut c = 0u32;
    for b in body {
        c ^= u32::from(*b) << 16;
        for _ in 0..8 {
            c <<= 1;
            if c & 0x100_0000 != 0 {
                c ^= 0x1ff_f409;
            }
        }
    }
    c & 0xff_ffff
}

/// An answer to radar, with `address` in its checksum.
fn answer(body: &str, address: u32) -> String {
    format!("{body}{:06X}", checksum(&bytes(body)) ^ address)
}

/// "I'm here" (DF11).
fn here(address: u32) -> String {
    answer(&format!("5D{address:06X}"), 0)
}

fn read(r: &mut Reader, b: &[u8], now: f64) -> Vec<Event> {
    let mut out = Vec::new();
    r.push(b, now, |e| out.push(e)).unwrap();
    out
}

fn times(e: &[Event]) -> Vec<Option<u64>> {
    e.iter()
        .map(|e| match e {
            Event::Message(m) => Some(m.time),
            _ => None,
        })
        .collect()
}

// ------------------------------------------------------------------------------ the Beast stream

#[test]
fn messages_come_out_whole_however_they_are_cut() {
    // 0x1a in the timestamp, which is doubled on the way
    let all = [
        frame(0x1a1a_0000_1a00, EVEN),
        frame(0x1a1a_0000_2a00, ALTITUDE),
    ]
    .concat();
    let whole = read(&mut Reader::default(), &all, 0.0);
    // the start of the message, 768 ticks before the timestamp
    assert_eq!(
        times(&whole),
        [Some(0x1a1a_0000_1a00 - 768), Some(0x1a1a_0000_2a00 - 768)]
    );
    for size in 1..all.len() {
        let mut r = Reader::default();
        let parts: Vec<Event> = all
            .chunks(size)
            .flat_map(|c| read(&mut r, c, 0.0))
            .collect();
        assert_eq!(parts, whole, "in parts of {size}");
    }
    let mut r = Reader::default();
    assert!(
        r.push(b"*8D4840D6202C;\n", 0.0, |_| ()).is_err(),
        "not Beast"
    );
    let mut lost = frame(HZ, EVEN);
    lost.truncate(12);
    lost.extend(frame(HZ, ODD));
    assert!(Reader::default().push(&lost, 0.0, |_| ()).is_err());
}

#[test]
fn only_messages_with_a_checksum_and_a_real_time_count() {
    let mut damaged = EVEN.to_owned();
    damaged.replace_range(10..11, "9");
    let heard = |time, hex: &str| read(&mut Reader::default(), &frame(time, hex), 0.0).len();
    assert_eq!(heard(HZ, EVEN), 1);
    assert_eq!(heard(HZ, &damaged), 0);
    // MLAT's own results and UAT, marked by readsb
    assert_eq!(heard(0xFF00_4D4C_4154, EVEN), 0);
    assert_eq!(heard(0xFF00_4D4C_4155, EVEN), 0);
    // a position of zeros
    let empty = answer("8D40621D58C38200000000", 0);
    assert_eq!(heard(HZ, &empty), 0);
    // Mode A/C and a Radarcape's position are passed over
    let mut other = b"\x1a1\0\0\0\0\0\x01\x40\x12\x34".to_vec();
    other.extend(b"\x1a5");
    other.extend([0; 21]);
    other.extend(frame(HZ, EVEN));
    assert_eq!(read(&mut Reader::default(), &other, 0.0).len(), 1);
}

#[test]
fn a_jump_of_the_clock_is_told_and_a_stray_time_is_not() {
    let mut r = Reader::default();
    let t = 1000 * HZ;
    read(&mut r, &frame(t, EVEN), 10.0);
    // late by a little: left out, as its order is wrong
    assert_eq!(read(&mut r, &frame(t - 9000, ODD), 10.0), []);
    // one stray
    assert_eq!(read(&mut r, &frame(t + 500 * HZ, ODD), 10.1), []);
    assert_eq!(read(&mut r, &frame(t + HZ / 5, ODD), 10.2).len(), 1);
    // a real jump: told until the time runs on from there, and then it goes on
    assert_eq!(read(&mut r, &frame(t + 700 * HZ, ODD), 10.3), []);
    assert_eq!(
        read(&mut r, &frame(t + 700 * HZ + 99, ODD), 10.3),
        [Event::Jump]
    );
    let after = read(&mut r, &frame(t + 700 * HZ + HZ / 10, EVEN), 10.4);
    assert_eq!(times(&after), [Some(t + 700 * HZ + HZ / 10 - 768)]);
}

#[test]
fn a_radarcape_says_which_clock_it_has() {
    let status = |a: u8, c: u8| {
        let mut f = b"\x1a4\0\0\0\0\0\0\0".to_vec();
        f.extend([a, 0, c]);
        f.extend([0; 11]);
        f
    };
    let mut r = Reader::default();
    let e = read(&mut r, &status(0x10, 0x80), 0.0);
    assert!(matches!(e[..], [Event::ClockChanged(_)]), "{e:?}");
    // 5 s and 1,000,000 ns after midnight, at the end of 120 us of message
    let e = read(&mut r, &frame(5 << 30 | 1_000_000, EVEN), 0.0);
    assert_eq!(times(&e), [Some(5_000_880_000)]);
    let mut r = Reader::default();
    read(&mut r, &status(0x10, 0), 0.0); // an old one: a second ahead
    let e = read(&mut r, &frame(5 << 30 | 1_000_000, ALTITUDE), 0.0);
    assert_eq!(times(&e), [Some(4_000_936_000)]);
    let mut core = Core::new(false);
    core.input(&status(0x10, 0x80), 0.0).unwrap();
    assert!(
        core.lines[1].contains(r#""frequency":1000000000"#)
            && core.lines[1].contains("utc_midnight")
    );
}

// ------------------------------------------------------------------------------ what is sent

/// A server's client that has heard its input for a while.
struct Try {
    core: Core,
    time: f64,
}

impl Try {
    fn new(split: bool) -> Try {
        let mut core = Core::new(split);
        core.input_connected();
        core.lines.clear();
        Try { core, time: 100.0 }
    }
    /// Hears a message 0.1 s later, and gives what was sent for it.
    fn hear(&mut self, hex: &str) -> Vec<Value> {
        self.time += 0.1;
        let f = frame((self.time * HZ as f64) as u64, hex);
        self.core.input(&f, self.time).unwrap();
        self.sent()
    }
    fn sent(&mut self) -> Vec<Value> {
        let l = std::mem::take(&mut self.core.lines);
        l.iter().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

#[test]
fn a_wanted_aircraft_without_positions_is_sent() {
    let mut t = Try::new(false);
    let a = 0x7c1234;
    let altitude = answer("20001838", a);
    t.hear(&here(a));
    t.core.update(101.0);
    t.hear(&here(a));
    t.core.update(106.0);
    t.core.report(106.0);
    assert_eq!(t.sent(), [json!({"seen": ["7c1234"]})]);
    assert!(t.hear(&altitude).is_empty(), "nobody asked");
    t.core.want(&[a, 0x7c9999], true);
    // nothing before the tenth message
    let mut n = 0;
    while t.hear(&altitude).is_empty() {
        n += 1;
        assert!(n < 10);
    }
    let sent = t.hear(&altitude);
    let time = (t.time * HZ as f64) as u64 - 768;
    assert_eq!(
        sent,
        [json!({"mlat": {"t": time, "m": altitude.to_lowercase()}})]
    );
    assert_eq!(t.hear(&here(a)).len(), 1);
    assert_eq!(t.hear(&answer("28001838", a)).len(), 1, "squawk");
    assert!(
        t.hear(&answer("20001838", 0x7c9999)).is_empty(),
        "never heard by itself"
    );
    t.core.want(&[a], false);
    assert!(t.hear(&altitude).is_empty(), "no longer wanted");
    // gone for two minutes
    t.core.update(t.time);
    t.time += 130.0;
    t.core.update(t.time);
    t.core.report(t.time);
    assert_eq!(t.sent(), [json!({"lost": ["7c1234"]})]);
}

#[test]
fn positions_set_the_clock_in_pairs_or_one_by_one() {
    for split in [false, true] {
        let mut t = Try::new(split);
        t.core.want(&[0x40621d], true);
        for _ in 0..12 {
            t.hear(EVEN);
        }
        let sent = t.hear(ODD);
        let kind = if split { "ssync" } else { "sync" };
        let last = &sent[0][kind];
        let now = (t.time * HZ as f64) as u64 - 768;
        if split {
            assert_eq!(*last, json!({"t": now, "m": ODD.to_lowercase()}));
        } else {
            assert_eq!(
                (&last["ot"], &last["om"]),
                (&json!(now), &json!(ODD.to_lowercase()))
            );
            assert_eq!(last["em"], EVEN.to_lowercase());
        }
        assert!(t.hear(EVEN)[0].get(kind).is_some());
        // it says itself where it is: its other messages aren't needed
        assert!(t.hear(&here(0x40621d)).is_empty());
        t.core.report(t.time);
        assert!(
            t.sent()
                .iter()
                .any(|l| l["rate_report"]["40621D"].is_number())
        );
        // too far apart
        t.time += 20.0;
        assert!(t.hear(ODD).is_empty());
    }
}

#[test]
fn a_position_without_altitude_or_too_coarse_sets_no_clock() {
    for body in ["8D40621D580002D690C8AC", "8D40621D90C382D690C8AC"] {
        let bad = answer(body, 0);
        let mut t = Try::new(true);
        t.core.want(&[0x40621d], true);
        for _ in 0..12 {
            t.hear(ODD);
        }
        assert!(t.hear(&bad).is_empty(), "{body}");
        // nor is it half of a pair
        assert!(t.hear(ODD).is_empty(), "{body}");
        assert_eq!(t.hear(EVEN).len(), 1);
    }
    let mut t = Try::new(true);
    for _ in 0..20 {
        assert!(t.hear(NAME).is_empty());
    }
}

// ------------------------------------------------------------------------------ the connection

#[test]
fn packets_hold_any_amount_and_come_back_the_same() {
    let mut pack = Pack::zlib();
    let mut back = Unpack::new(true);
    for lines in [1, 3, 20_000] {
        let mut l: Vec<String> = (0..lines)
            .map(|i| {
                json!({ "t": i * 7_919_u64 % 1_000_003, "m": format!("{:x}", i * 104_729) })
                    .to_string()
            })
            .collect();
        let want: Vec<Value> = l.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        let mut out = Vec::new();
        pack.pack(&mut l, &mut out);
        assert!(l.is_empty());
        let got: Vec<Value> = out
            .chunks(1000)
            .flat_map(|c| back.push(c).unwrap())
            .collect();
        assert_eq!(got, want);
    }
    let mut out = Vec::new();
    pack.pack(&mut Vec::new(), &mut out);
    assert!(out.is_empty(), "nothing to say sends nothing");
    assert!(Unpack::new(true).push(b"\0\x04junk").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_introduces_itself_and_starts_again_after_a_loss() {
    let (receiver, server) = (
        TcpListener::bind("127.0.0.1:0").await.unwrap(),
        TcpListener::bind("127.0.0.1:0").await.unwrap(),
    );
    let dir = tempfile::tempdir().unwrap();
    let stats = dir.path().join("stats.json");
    let at = |l: &TcpListener| l.local_addr().unwrap().to_string();
    tokio::spawn(run(Options {
        input: at(&receiver),
        server: at(&server),
        user: "name".into(),
        uuid: "id".into(),
        lat: 90.0,
        lon: 0.0,
        alt: 0.0,
        stats: Some(stats.clone()),
        log_every: Duration::from_secs(900),
    }));
    let wait = Duration::from_secs(20);
    // refused first, told when to come back
    for again in [true, false] {
        let (s, _) = tokio::time::timeout(wait, server.accept())
            .await
            .expect("in time")
            .unwrap();
        let mut s = BufReader::new(s);
        let mut line = String::new();
        s.read_line(&mut line).await.unwrap();
        let hello: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            (&hello["uuid"], &hello["user"]),
            (&json!("id"), &json!("name"))
        );
        assert_eq!(
            (&hello["lat"], &hello["clock_type"]),
            (&json!(90.0), &json!("dump1090"))
        );
        assert_eq!(
            (&hello["return_results"], &hello["udp_transport"]),
            (&json!(false), &json!(false))
        );
        if again {
            s.write_all(b"{\"deny\":[\"not now\"],\"reconnect_in\":1}\n")
                .await
                .unwrap();
            continue;
        }
        // the answer and the first packet at once
        let mut out = b"{\"compress\":\"zlib2\",\"split_sync\":true}\n".to_vec();
        Pack::zlib().pack(&mut vec![r#"{"stats":{"peer_count":3}}"#.into()], &mut out);
        s.write_all(&out).await.unwrap();
        let (mut r, _) = tokio::time::timeout(wait, receiver.accept())
            .await
            .expect("in time")
            .unwrap();
        let mut set = [0; 12];
        r.read_exact(&mut set).await.unwrap();
        assert_eq!(&set, b"\x1a1C\x1a1d\x1a1f\x1a1j");
        let mut back = Unpack::new(true);
        let mut got: Vec<Value> = Vec::new();
        let mut b = [0; 4096];
        while got.len() < 3 {
            let n = tokio::time::timeout(wait, s.read(&mut b))
                .await
                .expect("in time")
                .unwrap();
            got.extend(back.push(&b[..n]).unwrap());
        }
        assert_eq!(got[0], json!({"rate_report": {}}));
        assert_eq!(got[1], json!({"input_connected": "connected"}));
        assert_eq!(got[2]["clock_reset"]["frequency"], 12_000_000);
        wait_until(5, "the statistics file", || stats.exists()).await;
        let v: Value = serde_json::from_slice(&std::fs::read(&stats).unwrap()).unwrap();
        assert_eq!(
            (&v["peer_count"], &v["good_sync_percentage_last_hour"]),
            (&json!(3), &json!(100))
        );
        // the receiver goes away: said, and it is tried again
        drop(r);
        while !got.iter().any(|l| l.get("input_disconnected").is_some()) {
            let n = tokio::time::timeout(wait, s.read(&mut b))
                .await
                .expect("in time")
                .unwrap();
            got.extend(back.push(&b[..n]).unwrap());
        }
        tokio::time::timeout(wait, receiver.accept())
            .await
            .expect("again")
            .unwrap();
        // the server goes away: not back at once, as its ID may be about to change
        drop(s);
        let lost = std::time::Instant::now();
        tokio::time::timeout(wait, server.accept())
            .await
            .expect("again")
            .unwrap();
        assert!(
            lost.elapsed() >= Duration::from_secs(1),
            "{:?}",
            lost.elapsed()
        );
    }
}

#[test]
fn no_input_and_no_server_can_stop_it() {
    use rand::{Rng, RngCore, SeedableRng, rngs::StdRng};
    let mut rng = StdRng::seed_from_u64(1);
    let good = [
        frame(HZ, EVEN),
        frame(HZ * 2, ODD),
        frame(HZ * 3, ALTITUDE),
        frame(HZ * 4, NAME),
    ]
    .concat();
    for round in 0..3000 {
        // real messages with some bytes changed, and bytes that mean nothing at all
        let mut b = good.repeat(3);
        for _ in 0..rng.random_range(1..20) {
            let i = rng.random_range(0..b.len());
            b[i] = rng.random();
        }
        if round % 3 == 0 {
            rng.fill_bytes(&mut b);
            b[0] = 0x1a;
        }
        let mut core = Core::new(round % 2 == 0);
        core.want(&[0x40621d], true);
        for (i, part) in b.chunks(rng.random_range(1..200)).enumerate() {
            if core.input(part, i as f64).is_err() {
                break;
            }
            core.update(i as f64);
            core.report(i as f64);
        }
        for zlib2 in [true, false] {
            let _ = Unpack::new(zlib2).push(&b);
        }
    }
}

#[test]
fn an_aircraft_that_loses_its_position_is_sent_without_being_asked_for_again() {
    let mut t = Try::new(true);
    let a = 0x40621d;
    t.hear(&here(a));
    for _ in 0..12 {
        t.hear(EVEN);
        t.hear(ODD);
    }
    t.core.update(t.time);
    t.core.want(&[a], true);
    let altitude = answer("20001838", a);
    assert!(t.hear(&altitude).is_empty(), "it says where it is");
    for _ in 0..8 {
        t.time += 5.0;
        t.hear(&here(a));
        t.core.update(t.time);
    }
    assert_eq!(t.hear(&altitude).len(), 1, "it no longer does");
}
