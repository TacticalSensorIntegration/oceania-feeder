//! `oceania-feeder drones`: DJI DroneID from an ANTSDR E200 (DJI DroneID firmware) to the feed
//! server's `/feed/rid`.
//!
//! The ANTSDR's newer firmware connects to this computer and sends one text line per detection
//! (`dji_O,<protocol>,<MHz>,<dBm>,<model(code)>,<serial>,<drone lon>,<drone lat>,<pilot lon>,
//! <pilot lat>,<home lon>,<home lat>,<altitude/10>|<height>,<east>|<north>|<up cm/s>;`), over
//! TCP or UDP on [`DEFAULT_PORT`]. Only the ANTSDR's own address (`--antsdr`) is listened to.
//! Detections are posted in batches every [`EVERY`]; while the server can't be reached they wait,
//! at most [`MAX_WAITING`], newest kept.
use std::{
    collections::VecDeque,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::{TcpListener, UdpSocket},
};

use crate::{
    log,
    post::{self, Post, Timing},
};

pub const DEFAULT_PORT: u16 = 52002;
pub const EVERY: Duration = Duration::from_secs(2);
pub const MAX_WAITING: usize = 2000;
/// A connection from the ANTSDR that sends nothing for this long is closed.
const SILENCE: Duration = Duration::from_secs(3600);
/// Bytes of detections in one post at most (the server takes 256 KiB).
const MAX_POST: usize = 200 * 1024;
/// Longest line read from the ANTSDR.
const MAX_LINE: usize = 1024;

/// One detection as `/feed/rid` takes it, or `None` for a line that isn't one.
pub fn parse_line(line: &str) -> Option<Value> {
    let line = line.trim().trim_end_matches([';', ',']);
    let rest = line.strip_prefix("dji_O,")?;
    let p: Vec<&str> = rest.split(',').collect();
    if p.len() < 13 {
        return None;
    }
    let f = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    let protocol = p[0].trim();
    let freq = f(p[1]);
    let rssi = f(p[2]);
    // "DJI Mini 2(63)" for O2/O3; "dji(15529374)" for encrypted O4, the hash in brackets
    let (name, inner) = match p[3].split_once('(') {
        Some((n, i)) => (n.trim(), i.trim_end_matches(')').trim()),
        None => (p[3].trim(), ""),
    };
    let field5 = p[4].trim();
    let ok_id = |s: &str| {
        !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let (serial, model) = if ok_id(field5) && field5.len() >= 5 {
        let m = if name.is_empty() || name.eq_ignore_ascii_case("dji") {
            format!("DJI (O{protocol})")
        } else {
            format!("{name} (O{protocol})")
        };
        (field5.to_owned(), m)
    } else if protocol == "4" && ok_id(inner) {
        // encrypted O4: no serial, only a hash that stays the same for a flight
        (format!("O4-{inner}"), "DJI, encrypted (O4)".to_owned())
    } else {
        return None;
    };
    let (dlon, dlat) = (f(p[5]), f(p[6]));
    let (plon, plat) = (f(p[7]), f(p[8]));
    let (hlon, hlat) = (f(p[9]), f(p[10]));
    let mut hs = p[11].split('|');
    let alt = hs.next().and_then(f).map(|v| v * 10.0);
    let height = hs.next().and_then(f);
    let mut ss = p[12].split('|');
    let cm = |v: Option<f64>| v.map(|v| v / 100.0);
    let (e, n, u) = (
        cm(ss.next().and_then(f)),
        cm(ss.next().and_then(f)),
        cm(ss.next().and_then(f)),
    );
    let mut m = serde_json::Map::new();
    m.insert("via".into(), json!("dji"));
    m.insert("serial".into(), json!(serial));
    m.insert("model".into(), json!(model));
    let mut put = |k: &str, v: Option<f64>| {
        if let Some(v) = v {
            m.insert(k.into(), json!(v));
        }
    };
    put("lat", dlat);
    put("lon", dlon);
    put("alt", alt);
    put("height", height);
    put("speed_e", e);
    put("speed_n", n);
    put("speed_u", u);
    put("pilot_lat", plat);
    put("pilot_lon", plon);
    put("home_lat", hlat);
    put("home_lon", hlon);
    put("freq", freq);
    put("rssi", rssi);
    Some(Value::Object(m))
}

/// Detections waiting to be posted.
#[derive(Default, Clone)]
pub struct Queue(Arc<Mutex<VecDeque<Value>>>);

impl Queue {
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<Value>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn push(&self, v: Value) {
        let mut q = self.lock();
        if q.len() >= MAX_WAITING {
            q.pop_front();
        }
        q.push_back(v);
    }
    /// Everything queued, oldest first (for printing instead of posting).
    pub fn drain(&self) -> Vec<Value> {
        self.lock().drain(..).collect()
    }
    fn put_back(&self, items: Vec<Value>) {
        let mut q = self.lock();
        for v in items.into_iter().rev() {
            if q.len() >= MAX_WAITING {
                break;
            }
            q.push_front(v);
        }
    }
    /// The oldest detections, up to `max_bytes` of them as JSON (at least one if any wait).
    fn take_up_to(&self, max_bytes: usize) -> Vec<Value> {
        let mut q = self.lock();
        let mut out = Vec::new();
        let mut bytes = 0;
        while let Some(v) = q.front() {
            bytes += v.to_string().len() + 1;
            if !out.is_empty() && bytes > max_bytes {
                break;
            }
            out.extend(q.pop_front());
        }
        out
    }
    pub fn len(&self) -> usize {
        self.lock().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl post::Queue for Queue {
    type Item = Value;
    fn take(&self) -> Vec<Value> {
        self.take_up_to(MAX_POST)
    }
    fn put_back(&self, items: Vec<Value>) {
        self.put_back(items)
    }
    fn waiting(&self) -> bool {
        !self.is_empty()
    }
}

/// Queues the detections among the lines of `bytes`.
fn take_lines(bytes: &[u8], q: &Queue) {
    for v in String::from_utf8_lossy(bytes)
        .lines()
        .filter_map(parse_line)
    {
        q.push(v);
    }
}

/// Accepts the ANTSDR's TCP connections (from `antsdr` only) and reads its lines into `q`.
pub async fn listen_tcp(bind: SocketAddr, antsdr: IpAddr, q: Queue) -> std::io::Result<()> {
    take_tcp(TcpListener::bind(bind).await?, antsdr, q).await
}

async fn take_tcp(l: TcpListener, antsdr: IpAddr, q: Queue) -> std::io::Result<()> {
    loop {
        let Ok((s, from)) = l.accept().await else {
            // a connection gone before it was taken, or no file handles left: the port stays good
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if from.ip() != antsdr {
            // a line for each address: the settings page names the last one that tried
            log::problem(
                &format!("drones:refused:{}", from.ip()),
                &format!(
                    "drones: refused a connection from {}: only the ANTSDR's address is listened to",
                    from.ip()
                ),
            );
            continue;
        }
        eprintln!("drones: the ANTSDR connected");
        let q = q.clone();
        tokio::spawn(async move {
            let mut r = BufReader::new(s);
            let mut line = Vec::new();
            loop {
                line.clear();
                // the ANTSDR is silent while no drone flies (its heartbeat is off unless
                // heart_beate_time is set), so only a long silence ends the connection; a new
                // one from it is taken as it comes
                let read = tokio::time::timeout(SILENCE, async {
                    let mut lim = (&mut r).take(MAX_LINE as u64);
                    lim.read_until(b'\n', &mut line).await
                });
                match read.await {
                    Ok(Ok(n)) if n > 0 => take_lines(&line, &q),
                    _ => break,
                }
            }
            eprintln!("drones: the ANTSDR disconnected");
        });
    }
}

/// Reads the ANTSDR's UDP datagrams (from `antsdr` only) into `q`.
pub async fn listen_udp(bind: SocketAddr, antsdr: IpAddr, q: Queue) -> std::io::Result<()> {
    let s = UdpSocket::bind(bind).await?;
    let mut buf = vec![0u8; 8192];
    let mut heard = false;
    loop {
        let Ok((n, from)) = s.recv_from(&mut buf).await else {
            // Windows reports an earlier sender that has gone, or a datagram too long
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if from.ip() == antsdr {
            if !heard {
                heard = true;
                eprintln!("drones: the ANTSDR sends over UDP");
            }
            take_lines(&buf[..n], &q);
        }
    }
}

pub const BAD_ADDRESS: &str =
    "The ANTSDR's address must be four numbers with dots, such as 192.168.1.10.";
pub const BAD_PORT: &str = "The ANTSDR's port must be a number from 1024 to 65535.";

/// A port the ANTSDR can send to: not one of the system's own.
pub fn is_port(s: &str) -> bool {
    !s.starts_with('0') && s.parse::<u16>().is_ok_and(|p| p >= 1024)
}

/// Whether anything is at `at`, which nothing else here can say of an ANTSDR that hasn't connected:
/// a connection to one of `ports` that is taken or refused shows that something is there.
pub fn answers(at: Ipv4Addr, ports: &[u16], wait: Duration) -> bool {
    let tries: Vec<_> = ports
        .iter()
        .map(|&port| {
            std::thread::spawn(move || {
                match std::net::TcpStream::connect_timeout(&(at, port).into(), wait) {
                    Ok(_) => true,
                    Err(e) => e.kind() == std::io::ErrorKind::ConnectionRefused,
                }
            })
        })
        .collect();
    tries.into_iter().any(|t| t.join().unwrap_or(false))
}

/// An address an ANTSDR can have: this feeder listens on IPv4 only.
pub fn is_antsdr(s: &str) -> bool {
    s.parse::<Ipv4Addr>()
        .is_ok_and(|a| !a.is_unspecified() && !a.is_multicast() && !a.is_broadcast())
}

/// Most home networks share the first three numbers of an address: with others the ANTSDR is likely
/// out of reach, as one still at the address it was delivered with is.
pub fn other_network(a: &str, b: &str) -> bool {
    let net = |s: &str| s.parse::<Ipv4Addr>().map(|a| a.octets());
    matches!((net(a), net(b)), (Ok(a), Ok(b)) if a[..3] != b[..3])
}

/// How the ANTSDR is doing, from this program's log, in words for the settings page.
pub fn antsdr_in(log: &str) -> String {
    let (mut open, mut udp, mut other) = (0i32, false, None);
    for l in log.lines() {
        let Some((_, said)) = l.split_once("drones: ") else {
            continue;
        };
        if said.starts_with("listening on port") {
            (open, udp, other) = (0, false, None);
        } else if said.starts_with("the ANTSDR connected") {
            open += 1;
        } else if said.starts_with("the ANTSDR disconnected") {
            open = (open - 1).max(0);
        } else if said.starts_with("the ANTSDR sends over UDP") {
            udp = true;
        } else if let Some(from) = said.strip_prefix("refused a connection from ") {
            other = from.split(": ").next().filter(|a| is_antsdr(a));
        }
    }
    if open > 0 || udp {
        "The ANTSDR is connected.".into()
    } else if let Some(a) = other {
        format!(
            "Not connected yet, but something at {a} tried to connect. If that is the ANTSDR, enter that address."
        )
    } else {
        "The ANTSDR has not connected yet.".into()
    }
}

/// The body of one post.
fn body(receiver: &str, msgs: &[Value]) -> String {
    json!({"receiver": receiver, "msgs": msgs}).to_string()
}

/// What heard the drones; the server is told in a word.
#[derive(Clone, Copy)]
pub enum Receiver {
    /// This computer's own Bluetooth or Wi-Fi.
    Own,
    Antsdr,
    Sim,
}
#[cfg(windows)]
const OWN: &str = "other";
#[cfg(not(windows))]
const OWN: &str = "pi";

/// The posts to `/feed/rid`.
pub fn posts(receiver: Receiver, queue: Queue) -> Post<Queue> {
    Post {
        name: if matches!(receiver, Receiver::Own) {
            "rid"
        } else {
            "drones"
        },
        what: "detections",
        path: "/feed/rid",
        content_type: "application/json",
        queue,
        body: match receiver {
            Receiver::Own => |m| body(OWN, m),
            Receiver::Antsdr => |m| body("antsdr", m),
            Receiver::Sim => |m| body("sim", m),
        },
        count_every: 1000,
        timing: Timing::every(EVERY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_log_says_of_the_antsdr() {
        let start = "drones: listening on port 52002 (TCP and UDP) for the ANTSDR at 192.0.2.10\n";
        let on = "drones: the ANTSDR connected\n";
        let off = "drones: the ANTSDR disconnected\n";
        let says = |parts: &[&str]| antsdr_in(&parts.concat());
        assert!(says(&[]).contains("not connected"));
        assert!(says(&[start]).contains("not connected"));
        assert!(says(&[start, on]).contains("is connected"));
        // a new connection comes before the old one is given up
        assert!(says(&[start, on, on, off]).contains("is connected"));
        assert!(says(&[start, on, off]).contains("not connected"));
        assert!(says(&[start, on, start]).contains("not connected"));
        assert!(says(&[start, "drones: the ANTSDR sends over UDP\n"]).contains("is connected"));
        let other = "2026-12-27T00:00:00Z drones: refused a connection from 192.0.2.77: only the ANTSDR's address is listened to\n";
        assert!(says(&[start, other]).contains("at 192.0.2.77 tried"));
        assert!(says(&[start, other, on]).contains("is connected"));
    }

    #[test]
    fn something_at_an_address_answers_or_refuses() {
        let wait = Duration::from_secs(2);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open = l.local_addr().unwrap().port();
        assert!(answers(Ipv4Addr::LOCALHOST, &[open], wait), "taken");
        drop(l);
        assert!(answers(Ipv4Addr::LOCALHOST, &[open], wait), "refused");
        assert!(!answers(Ipv4Addr::LOCALHOST, &[], wait));
    }

    #[test]
    fn ports_an_antsdr_can_send_to() {
        for good in ["52002", "1024", "65535"] {
            assert!(is_port(good), "{good}");
        }
        for bad in ["", "0", "80", "1023", "65536", "052002", "52002 ", "x"] {
            assert!(!is_port(bad), "{bad}");
        }
    }

    #[test]
    fn an_antsdr_in_another_network() {
        assert!(other_network("192.168.1.10", "192.168.7.242"));
        assert!(!other_network("192.168.7.78", "192.168.7.242"));
        assert!(!other_network("192.168.1.10", ""));
    }

    #[test]
    fn addresses_an_antsdr_can_have() {
        for good in ["192.168.1.10", "10.0.0.7", "172.31.100.2"] {
            assert!(is_antsdr(good), "{good}");
        }
        for bad in [
            "",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "192.168.1",
            "192.168.1.256",
            "::1",
            "antsdr",
            "1.2.3.4 any",
        ] {
            assert!(!is_antsdr(bad), "{bad}");
        }
    }

    #[test]
    fn o3_lines() {
        let v = parse_line(
            "dji_O,3,5756.5,-71,DJI Mini 4 Pro(97),SIM0000000000001,151.2257,-33.8547,151.2223,-33.8597,151.2223,-33.8597,9.5|90,300|-200|50;\r\n",
        )
        .unwrap();
        assert_eq!(v["serial"], "SIM0000000000001");
        assert_eq!(v["model"], "DJI Mini 4 Pro (O3)");
        assert_eq!(v["lat"], -33.8547);
        assert_eq!(v["lon"], 151.2257);
        assert_eq!(v["pilot_lat"], -33.8597);
        assert_eq!(v["alt"], 95.0);
        assert_eq!(v["height"], 90.0);
        assert_eq!(v["speed_e"], 3.0);
        assert_eq!(v["speed_n"], -2.0);
        assert_eq!(v["speed_u"], 0.5);
        assert_eq!(v["rssi"], -71.0);
    }

    #[test]
    fn encrypted_o4_and_junk() {
        let v = parse_line("dji_O,4,2414.5,-80,dji(15529374),,0,0,0,0,0,0,0|0,0|0|0;").unwrap();
        assert_eq!(v["serial"], "O4-15529374");
        assert_eq!(v["model"], "DJI, encrypted (O4)");
        for bad in [
            "",
            "heartbeat",
            "dji_O,3,5756.5",
            "dji_O,3,5756.5,-71,DJI(1),,1,2,3,4,5,6,7|8,9|9|9;",
            "dji_O,3,5756.5,-71,DJI(1),bad serial!,1,2,3,4,5,6,7|8,9|9|9;",
        ] {
            assert!(parse_line(bad).is_none(), "{bad}");
        }
        // odd numbers are left out, not sent as text
        let v = parse_line("dji_O,3,x,-71,DJI Air 3(2),ABCDE12345,151.2,-33.8,y,z,,,nan|60,1|2|3;")
            .unwrap();
        assert!(v.get("freq").is_none() && v.get("pilot_lat").is_none() && v.get("alt").is_none());
        assert_eq!(v["height"], 60.0);
    }

    #[test]
    fn the_queue_keeps_the_newest() {
        let q = Queue::default();
        for i in 0..MAX_WAITING + 5 {
            q.push(json!(i));
        }
        assert_eq!(q.len(), MAX_WAITING);
        let all = q.drain();
        assert_eq!(all[0], json!(5));
        q.put_back(all);
        assert_eq!(q.len(), MAX_WAITING);
    }

    #[test]
    fn a_backlog_goes_out_in_posts_the_server_takes() {
        let q = Queue::default();
        for i in 0..MAX_WAITING {
            q.push(json!({"odid": "f".repeat(450), "n": i}));
        }
        let mut got = 0;
        while !q.is_empty() {
            let part = q.take_up_to(MAX_POST);
            assert!(body("pi", &part).len() < 256 * 1024);
            assert_eq!(part[0]["n"], got);
            got += part.len();
        }
        assert_eq!(got, MAX_WAITING);
        q.push(json!("x".repeat(100)));
        assert_eq!(q.take_up_to(10).len(), 1);
    }

    #[tokio::test]
    async fn only_the_antsdr_is_listened_to() {
        let q = Queue::default();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(take_tcp(l, "127.0.0.1".parse().unwrap(), q.clone()));
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        use tokio::io::AsyncWriteExt;
        s.write_all(b"dji_O,3,5756.5,-71,DJI Mini 4 Pro(97),SIM0000000000001,151.2,-33.8,151.2,-33.86,151.2,-33.86,9|90,0|0|0;\n")
            .await
            .unwrap();
        for _ in 0..500 {
            if !q.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(q.len(), 1);
        // from another address nothing would be read: 127.0.0.2 isn't the ANTSDR
        let q2 = Queue::default();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = l.local_addr().unwrap();
        tokio::spawn(take_tcp(l, "127.0.0.2".parse().unwrap(), q2.clone()));
        let mut s = tokio::net::TcpStream::connect(addr2).await.unwrap();
        let _ = s
            .write_all(b"dji_O,3,1,1,X(1),ABCDE12345,1,1,1,1,1,1,1|1,1|1|1;\n")
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(q2.is_empty());
    }
}
