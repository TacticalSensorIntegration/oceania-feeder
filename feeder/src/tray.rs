//! The Windows tray program, without its icon (that is `tray_main.rs`): the local pages on
//! `http://127.0.0.1:8504/`, for this PC only, and what the icon says.
//!
//! - `/`: tar1090's map; `/network/`: the network around this feeder; `/setup/`: position, account
//!   and settings.
//! - `/data/*`: what readsb writes.
//! - `GET /api/config`: the position, whether this PC is linked, and the dongle's state.
//! - `POST /api/position`: writes `position.ini`, which any signed-in user may change.
//! - `/api/link...` and `/api/around/...`: passed on to oceania-feeder's link endpoint, which holds the
//!   token; it never comes through here. What goes on is written afresh, never as the page sent it.
//! - `GET` and `POST /api/settings`: `feeder.ini`, which only an administrator may write, so saving
//!   asks for Windows' permission ([`System::save`]).
//! - `POST /api/receivers`: finds out what is plugged in; `POST /api/ais-test`: tests a dAISy.
//!
//! A web page elsewhere can't use any of it: only the `Host` 127.0.0.1 is answered, and all of `/api/`
//! but `/api/config` needs the header `X-Feeder`, which another site can't add, and no foreign `Origin`.

pub mod receivers;
pub mod settings;
pub mod status;
#[cfg(all(windows, feature = "tray"))]
pub mod win;

use std::{
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::Semaphore,
    time::timeout,
};

use crate::{
    around, drones,
    feeder::read_link,
    http::{self, Refusal, Request},
    log,
    map::{self, Answer, json_err},
    tunnel,
};
use receivers::{Found, Heard, Port};
use settings::Settings;
use status::{DONGLE_HELP, Dongle};

const MAX_BODY: usize = 2048;
const MAX_CONNECTIONS: usize = 64;
const READ_WAIT: Duration = Duration::from_secs(5);
/// How long oceania-feeder may take to answer, about the link and about the network around.
const LINK_WAIT: Duration = Duration::from_secs(2);
const AROUND_WAIT: Duration = Duration::from_secs(15);
const MAX_LINK_ANSWER: usize = 64 * 1024;
/// A new position starts readsb and MLAT again: not more often than this.
const POSITION_EVERY: Duration = Duration::from_secs(8);

/// What the pages need from Windows. These may take their time: they are called on a thread for it.
pub trait System: Send + Sync + 'static {
    /// Serial numbers of the RTL-SDRs plugged in, empty for one without its own; `None`: can't say.
    fn dongles(&self) -> Option<Vec<String>>;
    fn ports(&self) -> Vec<Port>;
    /// An AIS-catcher that isn't the feeder's runs on this PC.
    fn other_catcher(&self) -> bool;
    /// Listens to a COM port, up to 15 seconds: what is on it. Sends nothing to it.
    fn listen(&self, port: &str) -> Option<Heard>;
    /// Asks for permission and writes the settings. `Err`: why not, for the page.
    fn save(&self, s: &Settings) -> Result<(), String>;
    /// Has a dAISy send its test message, with the service that reads it paused.
    fn test_daisy(&self, port: &str, baud: u32) -> Result<String, String>;
    /// Whether anything is at this address in the network.
    fn answers(&self, at: Ipv4Addr) -> bool {
        drones::answers(at, &ANSWERS_ON, ANSWER_WAIT)
    }
}

/// Where an ANTSDR is asked whether it is there: its SSH and web ports. Nothing is sent to them.
const ANSWERS_ON: [u16; 2] = [22, 80];
const ANSWER_WAIT: Duration = Duration::from_secs(2);

pub struct Tray {
    /// The folder with `map`, `network` and `setup`.
    pub web: PathBuf,
    /// `%ProgramData%\Oceania Feeder`.
    pub data: PathBuf,
    /// Where the pages are: 8504, or a free one if that is taken.
    port: AtomicU16,
    /// oceania-feeder's link endpoint.
    pub link_port: u16,
    pub sys: Arc<dyn System>,
    /// The dongle as the icon last saw it.
    pub dongle: Mutex<Dongle>,
    pub listening: AtomicBool,
    last_position: Mutex<Option<Instant>>,
    /// One thing at a time that asks for permission or uses a COM port.
    busy: tokio::sync::Mutex<()>,
}

impl Tray {
    pub fn new(
        web: PathBuf,
        data: PathBuf,
        port: u16,
        link_port: u16,
        sys: Arc<dyn System>,
    ) -> Tray {
        Tray {
            web,
            data,
            port: AtomicU16::new(port),
            link_port,
            sys,
            dongle: Mutex::default(),
            listening: AtomicBool::new(false),
            last_position: Mutex::default(),
            busy: tokio::sync::Mutex::default(),
        }
    }

    pub fn port(&self) -> u16 {
        self.port.load(Ordering::Relaxed)
    }

    /// `link.ini` says this PC is linked.
    pub fn ini_linked(&self) -> bool {
        matches!(
            read_link(&self.data.join("state").join("link.ini")),
            Ok(Some(_))
        )
    }

    /// oceania-feeder's `/api/link`; `None` when it doesn't answer.
    pub async fn link(&self) -> Option<Value> {
        let (_, body) = ask(
            self.link_port,
            "GET",
            "/api/link",
            "",
            MAX_LINK_ANSWER,
            LINK_WAIT,
        )
        .await
        .ok()?;
        serde_json::from_slice(&body).ok()
    }
}

/// Serves the pages. Never returns.
pub async fn serve(t: Arc<Tray>) {
    let listener = loop {
        match tunnel::bind_local(t.port()).await {
            Ok(l) => break l,
            Err(e) => {
                // The icon of another signed-in user has it. This one's pages must be its own: the prompt
                // for permission appears where the program runs.
                if let Ok(l) = tunnel::bind_local(0).await
                    && let Ok(at) = l.local_addr()
                {
                    t.port.store(at.port(), Ordering::Relaxed);
                    break l;
                }
                log::problem(
                    "tray:bind",
                    &format!("The pages can't be served on 127.0.0.1:{}: {e}", t.port()),
                );
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    };
    t.listening.store(true, Ordering::Relaxed);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok((s, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue; // dropped: too many at once
        };
        let t = t.clone();
        tokio::spawn(async move {
            connection(s, &t).await;
            drop(permit);
        });
    }
}

fn guard(r: &Request, port: u16) -> Result<(), Refusal> {
    const NO: Refusal = (403, "forbidden");
    let here = format!("127.0.0.1:{port}");
    if r.header("host") != [here.as_str()] {
        return Err(NO);
    }
    if !r.path.starts_with("/api/") || r.path == "/api/config" {
        return Ok(());
    }
    let origin_ok = match r.header("origin")[..] {
        [] => true,
        [o] => o.strip_prefix("http://") == Some(here.as_str()),
        _ => false,
    };
    if r.header("x-feeder") == ["1"] && origin_ok {
        Ok(())
    } else {
        Err(NO)
    }
}

async fn connection(mut s: TcpStream, t: &Tray) {
    let read = timeout(
        READ_WAIT,
        http::read(&mut s, MAX_BODY, |r| guard(r, t.port())),
    );
    let (answer, head_only) = match read.await {
        Err(_) => return,
        Ok(Ok(r)) => (route(&r, t).await, r.method == "HEAD"),
        Ok(Err((status, words))) => (json_err(status, words), false),
    };
    let _ = timeout(map::WRITE_WAIT, async {
        let _ = map::send(&mut s, answer, head_only).await;
        let _ = s.shutdown().await;
        http::drain(&mut s).await;
    })
    .await;
}

async fn route(r: &Request, t: &Tray) -> Answer {
    let p = r.path.as_str();
    if p.starts_with("/api/") {
        return api(r, t)
            .await
            .unwrap_or_else(|(status, words)| json_err(status, &words));
    }
    if r.method != "GET" && r.method != "HEAD" {
        return Answer::Status(405);
    }
    if let Some(name) = p.strip_prefix("/data/") {
        return map::data_file(&t.data.join("run"), name);
    }
    let (folder, rest) = match p {
        "/setup" => return Answer::Redirect("/setup/"),
        "/network" => return Answer::Redirect("/network/"),
        _ if p.starts_with("/setup/") => ("setup", &p[6..]),
        _ if p.starts_with("/network/") => ("network", &p[8..]),
        _ => ("map", p),
    };
    match map::safe_file(&t.web.join(folder), rest) {
        Some(f) if f.is_file() => Answer::File(f),
        _ => Answer::Status(404),
    }
}

type No = (u16, String);

fn no<T>(status: u16, words: &str) -> Result<T, No> {
    Err((status, words.to_owned()))
}

fn ok(v: Value) -> Result<Answer, No> {
    Ok(Answer::Json(200, v, false))
}

fn body<'a, T: Deserialize<'a>>(r: &'a Request) -> Result<T, No> {
    serde_json::from_slice(&r.body).or_else(|_| no(400, "bad request"))
}

/// Runs one of [`System`]'s on a thread that may wait.
async fn wait<T: Send + 'static>(
    t: &Tray,
    f: impl FnOnce(&dyn System) -> T + Send + 'static,
) -> Result<T, No> {
    let sys = t.sys.clone();
    tokio::task::spawn_blocking(move || f(sys.as_ref()))
        .await
        .or_else(|_| no(500, "That stopped unexpectedly. Please try again."))
}

async fn api(r: &Request, t: &Tray) -> Result<Answer, No> {
    let busy = || {
        t.busy.try_lock().or_else(|_| {
            no(409, "The feeder is still busy with the last request: look for a Windows permission prompt, or wait a moment.")
        })
    };
    if let Some(kind) = r.path.strip_prefix("/api/around/") {
        if around::Kind::from_path(&r.path).is_none() {
            return no(404, "not found");
        }
        if r.method != "GET" {
            return no(405, "method not allowed");
        }
        let Some(nm) = around::radius(&r.query) else {
            return no(400, "bad request");
        };
        let path = format!("/api/around/{kind}?nm={nm}");
        return pass(t, "GET", &path, "", around::MAX_ANSWER, AROUND_WAIT).await;
    }
    match (r.method.as_str(), r.path.as_str()) {
        ("GET" | "HEAD", "/api/config") => ok(config(t)),
        ("POST", "/api/position") => {
            position(t, &body(r)?)?;
            ok(json!({}))
        }
        ("GET", "/api/link") => pass(t, "GET", "/api/link", "", MAX_LINK_ANSWER, LINK_WAIT).await,
        ("POST", "/api/link/cancel") => {
            pass(
                t,
                "POST",
                "/api/link/cancel",
                "",
                MAX_LINK_ANSWER,
                LINK_WAIT,
            )
            .await
        }
        ("POST", "/api/link/start") => {
            let asked = if r.body.is_empty() {
                Value::Null
            } else {
                body(r)?
            };
            let send = json!({"replace": asked["replace"] == true}).to_string();
            pass(
                t,
                "POST",
                "/api/link/start",
                &send,
                MAX_LINK_ANSWER,
                LINK_WAIT,
            )
            .await
        }
        ("GET", "/api/settings") => {
            let (dongles, ports) = wait(t, |s| (s.dongles(), s.ports())).await?;
            let ini = settings::read_all(&t.data);
            ok(json!({
                "settings": Settings::from_ini(&ini),
                "uuid": ini.get("uuid"),
                "linked": t.ini_linked(),
                "dongles": dongles,
                "ports": ports,
                "antsdr": antsdr(t, &Settings::from_ini(&ini)),
            }))
        }
        ("POST", "/api/settings") => {
            let s = body::<Settings>(r)?.tidy();
            let ini = settings::read_all(&t.data);
            s.check(!t.ini_linked() && !settings::has_position(&ini))
                .or_else(|why| no(400, why))?;
            let _one = busy()?;
            match wait(t, move |sys| sys.save(&s)).await? {
                Ok(()) => ok(json!({})),
                Err(why) => no(409, &why),
            }
        }
        ("POST", "/api/receivers") => {
            let now = body::<Settings>(r)?.tidy();
            let _one = busy()?;
            let (found, now) = wait(t, move |sys| (find(sys, &now), now)).await?;
            let (settings, notes) = receivers::plan(&found, &now);
            ok(json!({
                "settings": settings,
                "notes": notes,
                "dongles": found.dongles,
                "daisy": found.daisy.len(),
                "serial": found.serial.len(),
            }))
        }
        ("POST", "/api/ais-test") => {
            #[derive(Deserialize)]
            struct Test {
                port: String,
                baud: String,
            }
            let Test { port, baud } = body(r)?;
            if !settings::is_com(&port) || !settings::is_baud(&baud) {
                return no(
                    400,
                    "Choose the dAISy's COM port first, and a speed such as 38400.",
                );
            }
            let _one = busy()?;
            let baud = baud.parse().unwrap_or(crate::ais::DEFAULT_BAUD);
            match wait(t, move |sys| sys.test_daisy(&port, baud)).await? {
                Ok(version) => ok(json!({ "version": version })),
                Err(why) => no(409, &why),
            }
        }
        ("POST", "/api/antsdr-test") => {
            let typed = body::<Settings>(r)?.tidy();
            let at = match typed.antsdr.parse::<Ipv4Addr>() {
                Ok(at) if drones::is_antsdr(&typed.antsdr) => at,
                _ => return no(400, drones::BAD_ADDRESS),
            };
            if !drones::is_port(&typed.antsdr_port) {
                return no(400, drones::BAD_PORT);
            }
            let answers = wait(t, move |sys| sys.answers(at)).await?;
            let saved = Settings::from_ini(&settings::read_all(&t.data));
            ok(antsdr_test(t, &typed, &saved, answers))
        }
        (
            _,
            "/api/config" | "/api/position" | "/api/link" | "/api/link/cancel" | "/api/link/start"
            | "/api/settings" | "/api/receivers" | "/api/ais-test" | "/api/antsdr-test",
        ) => no(405, "method not allowed"),
        _ => no(404, "not found"),
    }
}

/// This PC's address on the way to `at`. Nothing is sent.
fn address_towards(at: &str) -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect((at, drones::DEFAULT_PORT)).ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

/// What the helper service's log says of the ANTSDR.
fn antsdr_log(t: &Tray) -> String {
    let log = std::fs::read(t.data.join("logs").join("drones_rCURRENT.log")).unwrap_or_default();
    drones::antsdr_in(&String::from_utf8_lossy(&log))
}

/// Why an ANTSDR at `at` may be out of this PC's reach, if their addresses say so.
fn apart(at: &str, here: Option<&String>) -> String {
    match here {
        Some(here) if drones::other_network(at, here) => format!(
            " {at} looks like another network than this PC's ({here}), which would keep them apart: \
             give the ANTSDR an address that starts like this PC's."
        ),
        _ => String::new(),
    }
}

/// What to set in the saved ANTSDR, and whether it is connected.
fn antsdr(t: &Tray, saved: &Settings) -> Value {
    let at = &saved.antsdr;
    if !drones::is_antsdr(at) {
        return Value::Null;
    }
    let here = address_towards(at);
    let mut says = antsdr_log(t);
    if says.contains("not connected") {
        says += &apart(at, here.as_ref());
    }
    json!({ "here": here, "port": saved.antsdr_port, "says": says })
}

/// The answer to "Test the ANTSDR" for the address and port typed: whether anything `answers` there,
/// and whether the ANTSDR has connected, which only the saved one can have.
fn antsdr_test(t: &Tray, typed: &Settings, saved: &Settings, answers: bool) -> Value {
    let (at, port) = (&typed.antsdr, &typed.antsdr_port);
    let is_saved = (at, port) == (&saved.antsdr, &saved.antsdr_port);
    let log = if is_saved {
        antsdr_log(t)
    } else {
        String::new()
    };
    let connected = log.contains("is connected");
    let here = address_towards(at);
    let says = if connected {
        log
    } else if !answers {
        let why = apart(at, here.as_ref());
        let check =
            " Check its power, its network cable and its address (192.168.1.10 as delivered).";
        format!(
            "Nothing answers at {at}.{}",
            if why.is_empty() { check } else { &why }
        )
    } else if !is_saved {
        format!(
            "Something answers at {at}. Save, then test again to see whether the ANTSDR connects."
        )
    } else {
        let to = match &here {
            Some(here) => {
                format!("In the ANTSDR, set tcp_serverip to {here} and tcp_serverport to {port}.")
            }
            None => "This PC has no network connection towards that address.".to_owned(),
        };
        format!("Something answers at {at}, but the ANTSDR has not connected to this PC. {to}")
    };
    json!({ "answers": answers, "connected": connected, "says": says })
}

fn config(t: &Tray) -> Value {
    let ini = settings::read_all(&t.data);
    let mut c = json!({ "linked": t.ini_linked() });
    for k in ["lat", "lon", "alt", "alt_amsl", "agl"] {
        if let Some(v) = ini.get(k).and_then(|v| v.parse::<f64>().ok())
            && v.is_finite()
        {
            c[k] = json!(v);
        }
    }
    let dongle = *t.dongle.lock().unwrap_or_else(|e| e.into_inner());
    c["dongle"] = json!(dongle.name());
    if dongle == Dongle::Missing {
        c["dongle_help"] = json!(DONGLE_HELP);
    }
    c
}

#[derive(Deserialize)]
struct Position {
    lat: f64,
    lon: f64,
    alt: f64,
    alt_amsl: f64,
    agl: f64,
}

fn position(t: &Tray, p: &Position) -> Result<(), No> {
    let values = [
        ("lat", p.lat, 90.0),
        ("lon", p.lon, 180.0),
        ("alt", p.alt, 10_000.0),
        ("alt_amsl", p.alt_amsl, 10_000.0),
        ("agl", p.agl, 1000.0),
    ];
    if values.iter().any(|(_, v, max)| v.abs() > *max) {
        return no(400, "That is not a position.");
    }
    let mut last = t.last_position.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|at| at.elapsed() < POSITION_EVERY) {
        return no(
            429,
            "Saved a moment ago: wait a few seconds and save again.",
        );
    }
    let mut text = "[position]\r\n".to_owned();
    for (k, v, _) in values {
        text += &format!("{k}={v}\r\n");
    }
    // In place: users may change this file, but make no new one beside it.
    let file = t.data.join("position.ini");
    std::fs::write(&file, text).or_else(|e| {
        let file = file.display();
        no(
            500,
            &format!(
                "Could not write {file} ({e}). Installing the feeder again fixes its permissions."
            ),
        )
    })?;
    *last = Some(Instant::now());
    Ok(())
}

/// What is plugged in. The COM ports not in use yet are listened to, all at once.
fn find(sys: &dyn System, now: &Settings) -> Found {
    let ports = sys.ports();
    let serial = std::thread::scope(|s| {
        let listening: Vec<_> = ports
            .iter()
            .filter(|p| p.candidate && p.name != now.aircraft_port && p.name != now.ais_port)
            .map(|p| s.spawn(|| sys.listen(&p.name)))
            .collect();
        listening
            .into_iter()
            .filter_map(|l| l.join().ok().flatten())
            .collect()
    });
    Found {
        dongles: sys.dongles(),
        serial,
        daisy: ports
            .into_iter()
            .filter(|p| p.daisy)
            .map(|p| p.name)
            .collect(),
        catcher: sys.other_catcher(),
    }
}

/// Passes a request on to oceania-feeder, and its answer back as it is.
async fn pass(
    t: &Tray,
    method: &str,
    path: &str,
    body: &str,
    max: usize,
    wait: Duration,
) -> Result<Answer, No> {
    Ok(
        match ask(t.link_port, method, path, body, max, wait).await {
            Ok((status, body)) => Answer::Raw(status, body),
            Err(()) => Answer::Json(
                503,
                json!({"state": "unavailable", "linked": false, "message": "The feeder service isn't running."}),
                false,
            ),
        },
    )
}

/// Asks oceania-feeder's link endpoint; `wait` is for the whole exchange. Not a word of it is logged.
async fn ask(
    port: u16,
    method: &str,
    path: &str,
    body: &str,
    max: usize,
    wait: Duration,
) -> Result<(u16, Vec<u8>), ()> {
    let exchange = async {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Feeder: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(request.as_bytes()).await.ok()?;
        let mut got = Vec::new();
        let most = max + 8 * 1024;
        s.take(most as u64 + 1).read_to_end(&mut got).await.ok()?;
        let end = got.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = std::str::from_utf8(&got[..end]).ok()?;
        let status = head.split(' ').nth(1)?.parse().ok()?;
        let length: usize = head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.trim().parse().ok())?;
        let answer = got.split_off(end + 4);
        (answer.len() == length && length <= max).then_some((status, answer))
    };
    timeout(wait, exchange).await.ok().flatten().ok_or(())
}
