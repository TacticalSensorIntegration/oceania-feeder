//! The Windows tray program's pages (`tray`) and what its icon says, with made-up receivers and a
//! stand-in for oceania-feeder's link endpoint. The icon itself is `windows/tests/test_tray.sh`'s.

mod common;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};

use common::*;
use oceania_feeder::tray::{
    self, System, Tray,
    receivers::{Found, Heard, Port, dongle_serial, plan},
    settings::Settings,
    status::{DONGLE_HELP, Dongle, Facts, Level, Status, dongle_in, mlat_in, serial_in},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const UUID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

// ------------------------------------------------------------------------------ made-up receivers

#[derive(Default)]
struct Fake {
    data: PathBuf,
    refuse: Mutex<bool>,
    tested: Mutex<Vec<(String, u32)>>,
    listened: Mutex<Vec<String>>,
}

impl System for Fake {
    fn dongles(&self) -> Option<Vec<String>> {
        Some(vec!["00001090".into(), "00000162".into()])
    }
    fn ports(&self) -> Vec<Port> {
        let port = |name: &str, daisy, candidate| Port {
            name: name.into(),
            daisy,
            candidate,
        };
        vec![
            port("COM1", false, false),
            port("COM5", true, false),
            port("COM7", false, true),
            port("COM8", false, true),
        ]
    }
    fn other_catcher(&self) -> bool {
        false
    }
    fn listen(&self, port: &str) -> Option<Heard> {
        std::thread::sleep(Duration::from_millis(700));
        self.listened.lock().unwrap().push(port.into());
        (port == "COM7").then(|| Heard {
            port: port.into(),
            kind: "aerobits".into(),
            baud: "115200".into(),
        })
    }
    fn save(&self, s: &Settings) -> Result<(), String> {
        if *self.refuse.lock().unwrap() {
            return Err("Not saved: Windows' permission was not given.".into());
        }
        s.save(&self.data.join("feeder.ini"))
            .map_err(|e| e.to_string())
    }
    fn test_daisy(&self, port: &str, baud: u32) -> Result<String, String> {
        self.tested.lock().unwrap().push((port.into(), baud));
        Ok("dAISy v5.17".into())
    }
    fn answers(&self, at: std::net::Ipv4Addr) -> bool {
        at.is_loopback()
    }
}

// ------------------------------------------------------------------------------ a stand-in for oceania-feeder

#[derive(Default)]
struct Up {
    seen: Vec<String>,
    /// The status and body to give; an empty body: never answers.
    answer: (u16, String),
    /// Sends the answer a byte at a time.
    drip: bool,
}

async fn helper(up: Arc<Mutex<Up>>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let up = up.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                loop {
                    let mut b = [0; 1024];
                    let n = s.read(&mut b).await.unwrap_or(0);
                    got.extend_from_slice(&b[..n]);
                    let text = String::from_utf8_lossy(&got).into_owned();
                    let whole = text.split_once("\r\n\r\n").is_some_and(|(h, b)| {
                        h.contains(&format!("Content-Length: {}\r\n", b.len()))
                    });
                    if n == 0 || whole {
                        break;
                    }
                }
                let ((status, body), drip) = {
                    let mut u = up.lock().unwrap();
                    u.seen.push(String::from_utf8_lossy(&got).into_owned());
                    (u.answer.clone(), u.drip)
                };
                if body.is_empty() {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
                let out = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                for part in out.as_bytes().chunks(if drip { 1 } else { out.len() }) {
                    if s.write_all(part).await.is_err() {
                        return;
                    }
                    if drip {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            });
        }
    });
    port
}

struct Site {
    port: u16,
    data: PathBuf,
    fake: Arc<Fake>,
    tray: Arc<Tray>,
    up: Arc<Mutex<Up>>,
    _dir: tempfile::TempDir,
}

fn web() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../web")
}

async fn site() -> Site {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    for d in ["state", "run"] {
        std::fs::create_dir_all(data.join(d)).unwrap();
    }
    let pages = dir.path().join("web");
    std::fs::create_dir_all(pages.join("map")).unwrap();
    std::fs::write(pages.join("map/index.html"), "<title>tar1090</title>").unwrap();
    std::fs::write(dir.path().join("web/secret.txt"), "MARKER-SECRET").unwrap();
    for d in ["setup", "network"] {
        std::fs::create_dir(pages.join(d)).unwrap();
        for f in std::fs::read_dir(web().join(d)).unwrap() {
            let f = f.unwrap();
            std::fs::copy(f.path(), pages.join(d).join(f.file_name())).unwrap();
        }
    }
    std::fs::write(
        data.join("feeder.ini"),
        format!("[feeder]\r\nhost=\r\nport=30004\r\nuuid={UUID}\r\ngain=auto\r\nrid=off\r\n"),
    )
    .unwrap();
    let up = Arc::new(Mutex::new(Up {
        answer: (200, r#"{"state":"unlinked","linked":false}"#.into()),
        ..Up::default()
    }));
    let fake = Arc::new(Fake {
        data: data.clone(),
        ..Fake::default()
    });
    let port = free_port();
    let tray = Arc::new(Tray::new(
        pages,
        data.clone(),
        port,
        helper(up.clone()).await,
        fake.clone(),
    ));
    tokio::spawn(tray::serve(tray.clone()));
    wait_until(10, "the pages are served", || {
        tray.listening.load(Ordering::Relaxed)
    })
    .await;
    Site {
        port,
        data,
        fake,
        tray,
        up,
        _dir: dir,
    }
}

impl Site {
    async fn raw(&self, request: String) -> (u16, String, String) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut buf))
            .await
            .expect("an answer in time")
            .unwrap();
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head.split(' ').nth(1).and_then(|c| c.parse().ok());
        (status.unwrap_or(0), head.to_owned(), body.to_owned())
    }
    async fn with(&self, method: &str, path: &str, headers: &str, body: &str) -> (u16, String) {
        let (status, _, body) = self
            .raw(format!(
                "{method} {path} HTTP/1.1\r\n{headers}Content-Length: {}\r\n\r\n{body}",
                body.len()
            ))
            .await;
        (status, body)
    }
    /// As the page asks.
    async fn page(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        let port = self.port;
        let headers = format!(
            "Host: 127.0.0.1:{port}\r\nX-Feeder: 1\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: a=b\r\n"
        );
        self.with(method, path, &headers, body).await
    }
    fn seen(&self) -> usize {
        self.up.lock().unwrap().seen.len()
    }
    fn last(&self) -> String {
        self.up.lock().unwrap().seen.last().cloned().unwrap()
    }
    fn ini(&self) -> String {
        std::fs::read_to_string(self.data.join("feeder.ini")).unwrap()
    }
}

fn settings() -> Value {
    json!({"gain": "auto", "mlat": true, "dongle": "", "port": "30004", "ais_baud": "38400"})
}

// ------------------------------------------------------------------------------ the pages

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_page_itself_may_ask() {
    let s = site().await;
    let own = format!("Host: 127.0.0.1:{}\r\n", s.port);
    let set = settings().to_string();
    let test = json!({"port": "COM5", "baud": "38400"}).to_string();
    let place = json!({"lat": 1, "lon": 1, "alt": 1, "alt_amsl": 1, "agl": 1}).to_string();
    for (method, path, body) in [
        ("GET", "/api/link", ""),
        ("POST", "/api/link/start", ""),
        ("POST", "/api/link/cancel", ""),
        ("GET", "/api/around/ships", ""),
        ("POST", "/api/position", place.as_str()),
        ("GET", "/api/settings", ""),
        ("POST", "/api/settings", set.as_str()),
        ("POST", "/api/receivers", set.as_str()),
        ("POST", "/api/ais-test", test.as_str()),
        ("POST", "/api/antsdr-test", set.as_str()),
    ] {
        for (what, headers) in [
            ("no X-Feeder", own.clone()),
            (
                "another site",
                format!("{own}X-Feeder: 1\r\nOrigin: https://evil.example\r\n"),
            ),
            (
                "another local port",
                format!("{own}X-Feeder: 1\r\nOrigin: http://127.0.0.1:1\r\n"),
            ),
            (
                "localhost",
                format!("Host: localhost:{}\r\nX-Feeder: 1\r\n", s.port),
            ),
            (
                "another name (DNS rebinding)",
                format!("Host: evil.example:{}\r\nX-Feeder: 1\r\n", s.port),
            ),
        ] {
            let (st, _) = s.with(method, path, &headers, body).await;
            assert_eq!(st, 403, "{method} {path}: {what}");
        }
    }
    assert_eq!(s.seen(), 0, "nothing was passed on");
    assert!(!s.data.join("position.ini").exists());
    assert!(s.fake.tested.lock().unwrap().is_empty());
    assert!(s.fake.listened.lock().unwrap().is_empty());
    let (st, _) = s.with("GET", "/", "Host: evil.example\r\n", "").await;
    assert_eq!(st, 403, "nor is the map under another name");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_requests_go_on_written_afresh() {
    let s = site().await;
    let (st, body) = s.page("GET", "/api/link", "").await;
    assert_eq!(
        (st, body.as_str()),
        (200, r#"{"state":"unlinked","linked":false}"#)
    );
    let seen = s.last().to_lowercase();
    assert!(seen.contains("x-feeder: 1") && seen.contains("host: 127.0.0.1:"));
    assert!(!seen.contains("origin") && !seen.contains("cookie"));

    let sent = |s: &Site| s.last().split_once("\r\n\r\n").unwrap().1.to_owned();
    s.page(
        "POST",
        "/api/link/start",
        r#"{"replace": true, "token": "MARKER", "server": "evil.example"}"#,
    )
    .await;
    assert_eq!(sent(&s), r#"{"replace":true}"#);
    for body in ["", r#"{"replace": "true"}"#] {
        let (st, _) = s.page("POST", "/api/link/start", body).await;
        assert_eq!((st, sent(&s).as_str()), (200, r#"{"replace":false}"#));
    }
    s.page("POST", "/api/link/cancel", r#"{"a": "MARKER"}"#)
        .await;
    assert_eq!(sent(&s), "");

    s.page("GET", "/api/around/ships?nm=50", "").await;
    assert!(s.last().starts_with("GET /api/around/ships?nm=50 HTTP"));
    s.page("GET", "/api/around/ships", "").await;
    assert!(s.last().starts_with("GET /api/around/ships?nm=100 HTTP"));

    let before = s.seen();
    for (want, method, path, body) in [
        (400, "POST", "/api/link/start", "not json"),
        (405, "POST", "/api/link", ""),
        (405, "GET", "/api/link/start", ""),
        (405, "PUT", "/api/link/cancel", ""),
        (404, "GET", "/api/link/unlink", ""),
        (404, "POST", "/api/account/signin", "{}"),
        (404, "GET", "/API/link", ""),
        (404, "POST", "/api/link/start/", ""),
        (400, "GET", "/api/around/ships?nm=0", ""),
        (400, "GET", "/api/around/ships?nm=251", ""),
        (400, "GET", "/api/around/ships?nm=50&token=MARKER", ""),
        (404, "GET", "/api/around/boats", ""),
        (405, "POST", "/api/around/ships", ""),
    ] {
        let (st, _) = s.page(method, path, body).await;
        assert_eq!(st, want, "{method} {path}");
    }
    let big = format!(r#"{{"replace": true, "pad": "{}"}}"#, "x".repeat(3000));
    assert_eq!(s.page("POST", "/api/link/start", &big).await.0, 413);
    assert_eq!(s.seen(), before, "none of these was passed on");

    // oceania-feeder's own refusal comes back as it is, and a long answer about the network whole
    s.up.lock().unwrap().answer = (409, r#"{"error":"no"}"#.into());
    assert_eq!(
        s.page("GET", "/api/link", "").await,
        (409, r#"{"error":"no"}"#.into())
    );
    let long = format!(r#"{{"ships":"{}"}}"#, "x".repeat(200_000));
    s.up.lock().unwrap().answer = (200, long.clone());
    assert_eq!(s.page("GET", "/api/around/ships", "").await, (200, long));
    let (st, body) = s.page("GET", "/api/link", "").await;
    assert!(st == 503 && body.contains(r#""state":"unavailable""#));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_oceania_feeder_holds_nothing_up() {
    let s = site().await;
    for (drip, answer) in [(false, ""), (true, r#"{"state":"unlinked"}"#)] {
        {
            let mut up = s.up.lock().unwrap();
            (up.drip, up.answer) = (drip, (200, answer.into()));
        }
        let start = Instant::now();
        let link = async {
            let (st, body) = s.page("POST", "/api/link/cancel", "").await;
            assert!(
                st == 503
                    && body.contains(r#""state":"unavailable""#)
                    && body.contains("isn't running"),
                "{st} {body}"
            );
            assert!(start.elapsed() < Duration::from_secs(4));
        };
        let file = async {
            assert_eq!(s.page("GET", "/setup/setup.css", "").await.0, 200);
            assert!(
                start.elapsed() < Duration::from_secs(1),
                "pages come meanwhile"
            );
        };
        tokio::join!(link, file);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pages_and_readsbs_files_are_served_and_nothing_else() {
    let s = site().await;
    for (path, has) in [
        ("/", "tar1090"),
        ("/setup/", "id=\"tab-settings\""),
        ("/setup/account.js", "/api/link/start"),
        ("/setup/settings.js", "/api/settings"),
        ("/network/", "<h1>Network</h1>"),
    ] {
        let (st, body) = s.page("GET", path, "").await;
        assert!(st == 200 && body.contains(has), "{path}: {st}");
    }
    for path in [
        "/secret.txt",
        "/../secret.txt",
        "/setup/../secret.txt",
        "/network/%2e%2e%5csecret.txt",
        "/setup/nothing.js",
        "/data/../feeder.ini",
        "/data/stats.json",
    ] {
        let (st, body) = s.page("GET", path, "").await;
        assert!(st == 404 && !body.contains("MARKER"), "{path}: {st}");
    }
    assert_eq!(s.page("POST", "/", "").await.0, 405);
    // without readsb the map still loads, empty
    let host = format!("Host: 127.0.0.1:{}\r\n\r\n", s.port);
    let get = |p: &str| s.raw(format!("GET {p} HTTP/1.1\r\n{host}"));
    let (st, head, body) = get("/data/aircraft.json").await;
    assert!(st == 200 && head.contains("X-Feeder-Stand-In: 1") && body.contains("\"aircraft\":[]"));
    let real = r#"{"now":1,"aircraft":[{"hex":"7c1234"}]}"#;
    std::fs::write(s.data.join("run/aircraft.json"), real).unwrap();
    let (_, head, body) = get("/data/aircraft.json").await;
    assert!(!head.contains("Stand-In") && head.contains("no-store") && body == real);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_learns_the_link_the_position_and_the_dongle() {
    let s = site().await;
    let link = s.data.join("state/link.ini");
    let config = || async {
        // without X-Feeder: the map's banner asks too
        let host = format!("Host: 127.0.0.1:{}\r\n", s.port);
        let (st, body) = s.with("GET", "/api/config", &host, "").await;
        assert_eq!(st, 200);
        assert!(!body.contains(UUID) && !body.contains("30004"));
        serde_json::from_str::<Value>(&body).unwrap()
    };
    for (text, want) in [
        (String::new(), false),
        ("linked=1\r\n".into(), false),
        (format!("linked=1\r\nuuid={UUID}\r\n"), true),
        (format!("linked=0\r\nuuid={UUID}\r\n"), false),
    ] {
        std::fs::write(&link, &text).unwrap();
        assert_eq!(config().await["linked"], want, "{text}");
    }
    let c = config().await;
    assert!(c["dongle"] == "unknown" && c.get("dongle_help").is_none());
    *s.tray.dongle.lock().unwrap() = Dongle::Missing;
    let c = config().await;
    assert!(c["dongle"] == "missing" && c["dongle_help"] == DONGLE_HELP);

    let save = |lat: Value| {
        let body = json!({"lat": lat, "lon": 151.21, "alt": 60.5, "alt_amsl": 38.2, "agl": 5});
        let s = &s;
        async move { s.page("POST", "/api/position", &body.to_string()).await.0 }
    };
    assert_eq!(save(json!(91)).await, 400);
    assert_eq!(save(json!("-33.8\r\nhost=evil")).await, 400);
    assert_eq!(save(json!(-33.857)).await, 200);
    assert_eq!(save(json!(-33.857)).await, 429, "not twice in a moment");
    assert_eq!(
        std::fs::read_to_string(s.data.join("position.ini")).unwrap(),
        "[position]\r\nlat=-33.857\r\nlon=151.21\r\nalt=60.5\r\nalt_amsl=38.2\r\nagl=5\r\n"
    );
    let c = config().await;
    assert!(c["lat"] == -33.857 && c["agl"] == 5.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_are_shown_checked_and_saved() {
    let s = site().await;
    let (st, body) = s.page("GET", "/api/settings", "").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(st, 200);
    assert_eq!(v["uuid"], UUID);
    assert_eq!(v["dongles"], json!(["00001090", "00000162"]));
    assert_eq!(v["ports"][1], json!({"name": "COM5", "daisy": true}));
    assert_eq!(v["settings"]["gain"], "auto");

    // both serial receivers: an Aerobits for aircraft, a dAISy for ships
    let mut set = settings();
    set["aircraft_port"] = json!("COM7");
    set["receiver"] = json!("serial");
    set["ais_port"] = json!("COM5");
    set["gain"] = json!(" 38.6 ");
    let (st, body) = s.page("POST", "/api/settings", &set.to_string()).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(
        s.ini(),
        format!(
            "[feeder]\r\nport=30004\r\nuuid={UUID}\r\ngain=38.6\r\nrid=off\r\nmlat=1\r\nais_port=COM5\r\nais_baud=38400\r\naircraft_port=COM7\r\nreceiver=serial\r\n"
        )
    );

    let before = s.ini();
    set["ais_port"] = json!("COM7");
    let (st, body) = s.page("POST", "/api/settings", &set.to_string()).await;
    assert!(st == 400 && body.contains("One COM port"), "{body}");
    set["ais_port"] = json!("COM5");
    set["uuid"] = json!("x");
    let (st, _) = s.page("POST", "/api/settings", &set.to_string()).await;
    assert_eq!(st, 400, "nothing but the settings can be set");
    *s.fake.refuse.lock().unwrap() = true;
    let (st, body) = s
        .page("POST", "/api/settings", &settings().to_string())
        .await;
    assert!(st == 409 && body.contains("permission was not given"));
    assert_eq!(s.ini(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_says_how_the_antsdr_is_doing() {
    let s = site().await;
    let look = async || -> Value {
        let (st, body) = s.page("GET", "/api/settings", "").await;
        assert_eq!(st, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    assert_eq!(look().await["antsdr"], Value::Null, "none is set");
    let ini = s.data.join("feeder.ini");
    let old = std::fs::read_to_string(&ini).unwrap();
    std::fs::write(&ini, format!("{old}antsdr=127.0.0.1\r\n")).unwrap();
    let v = look().await;
    assert_eq!(v["settings"]["antsdr"], "127.0.0.1");
    assert_eq!(
        v["antsdr"]["here"], "127.0.0.1",
        "this PC, as the ANTSDR sees it"
    );
    assert_eq!(v["antsdr"]["port"], "52002");
    assert!(
        v["antsdr"]["says"]
            .as_str()
            .unwrap()
            .contains("not connected")
    );
    std::fs::create_dir_all(s.data.join("logs")).unwrap();
    std::fs::write(
        s.data.join("logs").join("drones_rCURRENT.log"),
        "drones: listening on port 52002 (TCP and UDP) for the ANTSDR at 127.0.0.1\ndrones: the ANTSDR connected\n",
    )
    .unwrap();
    assert!(
        look().await["antsdr"]["says"]
            .as_str()
            .unwrap()
            .contains("is connected")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_antsdr_typed_is_tested() {
    let s = site().await;
    let test = async |at: &str, port: &str| -> (u16, Value) {
        let typed = json!({"antsdr": at, "antsdr_port": port}).to_string();
        let (st, body) = s.page("POST", "/api/antsdr-test", &typed).await;
        (st, serde_json::from_str(&body).unwrap())
    };
    let says = |v: &Value| v["says"].as_str().unwrap().to_owned();
    for (at, port) in [("", ""), ("antsdr.local", ""), ("127.0.0.1", "80")] {
        assert_eq!(test(at, port).await.0, 400, "{at} {port}");
    }
    let (st, v) = test("192.0.2.10", "").await;
    assert_eq!((st, &v["answers"]), (200, &json!(false)));
    assert!(says(&v).contains("Nothing answers at 192.0.2.10"), "{v}");
    // one that answers but isn't saved yet can't have connected
    let (_, v) = test("127.0.0.1", "").await;
    assert_eq!(
        (&v["answers"], &v["connected"]),
        (&json!(true), &json!(false))
    );
    assert!(says(&v).contains("Save, then test again"), "{v}");
    let ini = s.data.join("feeder.ini");
    let old = std::fs::read_to_string(&ini).unwrap();
    std::fs::write(
        &ini,
        format!("{old}antsdr=127.0.0.1\r\nantsdr_port=52003\r\n"),
    )
    .unwrap();
    let (_, v) = test("127.0.0.1", "52003").await;
    assert!(says(&v).contains("tcp_serverport to 52003"), "{v}");
    // the saved one on another port is another setting
    assert!(says(&test("127.0.0.1", "").await.1).contains("Save, then test again"));
    std::fs::create_dir_all(s.data.join("logs")).unwrap();
    std::fs::write(
        s.data.join("logs").join("drones_rCURRENT.log"),
        "drones: listening on port 52003 (TCP and UDP) for the ANTSDR at 127.0.0.1\ndrones: the ANTSDR connected\n",
    )
    .unwrap();
    let (_, v) = test("127.0.0.1", "52003").await;
    assert_eq!(v["connected"], true);
    assert!(says(&v).contains("is connected"), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn receivers_are_found_and_a_daisy_is_tested() {
    let s = site().await;
    let start = Instant::now();
    let (st, body) = s
        .page("POST", "/api/receivers", &settings().to_string())
        .await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(st, 200);
    let set = &v["settings"];
    assert_eq!(set["aircraft_port"], "COM7");
    assert_eq!(set["ais_port"], "COM5");
    assert_eq!(
        (&set["dongle"], &set["ais_dongle"]),
        (&json!("00001090"), &json!("00000162"))
    );
    assert!(v["notes"][0].as_str().unwrap().contains("Aerobits on COM7"));
    assert!(
        start.elapsed() < Duration::from_millis(1300),
        "both ports at once"
    );
    let mut listened = s.fake.listened.lock().unwrap().clone();
    listened.sort();
    assert_eq!(
        listened,
        ["COM7", "COM8"],
        "not the dAISy, nor a port of the board"
    );

    // a port in use is left alone
    s.fake.listened.lock().unwrap().clear();
    let mut now = settings();
    now["aircraft_port"] = json!("COM7");
    s.page("POST", "/api/receivers", &now.to_string()).await;
    assert_eq!(*s.fake.listened.lock().unwrap(), ["COM8"]);

    let test = |port: &str, baud: &str| {
        let body = json!({"port": port, "baud": baud}).to_string();
        let s = &s;
        async move { s.page("POST", "/api/ais-test", &body).await }
    };
    let (st, body) = test("COM5", "38400").await;
    assert!(st == 200 && body.contains("dAISy v5.17"));
    for (port, baud) in [
        ("", "38400"),
        ("COM5 --x", "38400"),
        ("..\\pipe\\x", "38400"),
        ("COM5", "1"),
    ] {
        assert_eq!(test(port, baud).await.0, 400, "{port} {baud}");
    }
    assert_eq!(*s.fake.tested.lock().unwrap(), [("COM5".into(), 38400)]);
}

/// For looking at the pages in a browser: `cargo test --test tray preview -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "serves the pages for some minutes"]
async fn preview() {
    let s = site().await;
    let ini = s.data.join("feeder.ini");
    let old = std::fs::read_to_string(&ini).unwrap();
    std::fs::write(&ini, format!("{old}antsdr=192.168.1.10\r\n")).unwrap();
    println!("PREVIEW http://127.0.0.1:{}/setup/#settings", s.port);
    tokio::time::sleep(Duration::from_secs(300)).await;
}

#[test]
fn the_pages_hold_no_inline_code_and_ask_for_no_password() {
    let read = |f: &str| std::fs::read_to_string(web().join(f)).unwrap();
    let html = read("setup/index.html").to_lowercase();
    for bad in ["<style", "style=", "javascript:", " onclick", " onload"] {
        assert!(!html.contains(bad), "{bad}");
    }
    assert_eq!(
        html.matches("<script").count(),
        html.matches("<script src=\"/").count()
    );
    for link in html
        .split("href=\"")
        .skip(1)
        .chain(html.split("src=\"").skip(1))
    {
        assert!(
            ["/", "#account", "https://my.oceania.watch\""]
                .iter()
                .any(|ok| link.starts_with(ok)),
            "{}",
            &link[..40]
        );
    }
    for f in [
        "setup/setup.js",
        "setup/account.js",
        "setup/settings.js",
        "network/network.js",
        "map-config.js",
    ] {
        let js = read(f);
        for bad in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
        ] {
            assert!(!js.contains(bad), "{f}: {bad}");
        }
    }
    let account = read("setup/account.js").to_lowercase();
    for bad in [
        "password",
        "2fa",
        "username",
        "unlink\"",
        "sign out",
        "http://",
        "https://my",
    ] {
        assert!(
            !account.contains(bad) && !html.contains("type=\"password"),
            "{bad}"
        );
    }
    for f in ["setup/index.html", "setup/settings.js", "setup/account.js"] {
        assert!(!read(f).to_lowercase().contains("aggregator"), "{f}");
    }
}

// ------------------------------------------------------------------------------ settings

#[test]
fn what_the_page_accepts_the_service_runs() {
    use oceania_feeder::feeder::{Paths, Plan, Role, plans};
    let good = Settings::from_ini(&Default::default());
    let make = |f: fn(&mut Settings)| {
        let mut s = good.clone();
        f(&mut s);
        s
    };
    let ok: [fn(&mut Settings); 8] = [
        |_| {},
        |s| s.gain = "49.6".into(),
        |s| s.dongle = "00001090".into(),
        |s| {
            s.host = "192.0.2.1".into();
            s.port = "30004".into();
            s.mlat = false;
        },
        |s| {
            s.aircraft_port = "COM7".into();
            s.receiver = "serial".into();
        },
        |s| s.aircraft_port = "COM12".into(),
        |s| {
            s.receiver = "none".into();
            s.ais_port = "COM5".into();
            s.ais_dongle = "AIS1".into();
        },
        |s| {
            // drones only
            s.receiver = "none".into();
            s.antsdr = "192.168.1.10".into();
        },
    ];
    for (i, f) in ok.into_iter().enumerate() {
        let s = make(f);
        assert_eq!(s.check(true), Ok(()), "{i}");
        let dir = tempfile::tempdir().unwrap();
        let ini = dir.path().join("feeder.ini");
        std::fs::write(&ini, format!("[feeder]\r\nuuid={UUID}\r\n")).unwrap();
        std::fs::create_dir(dir.path().join("helper")).unwrap();
        s.save(&ini).unwrap();
        let p = Paths {
            app: "app".into(),
            data: dir.path().into(),
        };
        for role in [Role::Feeder, Role::Helper] {
            for (name, plan) in plans(role, &p) {
                assert!(!matches!(plan, Plan::Bad(_)), "{i} {name}: {plan:?}");
            }
        }
        let again = Settings::from_ini(&tray::settings::read_all(dir.path()));
        assert_eq!(again, s, "{i}: read back as saved");
    }
    let bad: [fn(&mut Settings); 19] = [
        |s| s.antsdr = "antsdr.local".into(),
        |s| s.antsdr = "192.168.1.10 --sim".into(),
        |s| {
            s.antsdr = "192.168.1.10".into();
            s.antsdr_port = "80".into();
        },
        |s| s.gain = "loud".into(),
        |s| s.gain = "1..2".into(),
        |s| s.host = "a b".into(),
        |s| s.host = "a".into(), // no port
        |s| s.port = "70000".into(),
        |s| s.port = "x".into(),
        |s| s.ais_port = "/dev/tty".into(),
        |s| {
            s.ais_port = "COM5".into();
            s.ais_baud = "9".into();
        },
        |s| s.aircraft_port = "COM0".into(),
        |s| s.dongle = "a&b".into(),
        |s| s.dongle = "a\nhost=evil".into(),
        |s| {
            s.dongle = "1".into();
            s.ais_dongle = "1".into();
        },
        |s| s.ais_dongle = "AIS1".into(), // which is for aircraft?
        |s| s.receiver = "serial".into(),
        |s| s.receiver = "none".into(),
        |s| {
            // MLAT to an own server without a position
            s.host = "a".into();
            s.port = "1".into();
        },
    ];
    for (i, f) in bad.into_iter().enumerate() {
        assert!(make(f).check(true).is_err(), "{i}");
    }
}

// ------------------------------------------------------------------------------ Find receivers

/// The settings chosen for these receivers, as `dongle ais_dongle aircraft_port ais_port receiver`
/// (`-` for empty), and the notes.
fn chosen(found: Value, now: Value) -> (String, String) {
    let found: Found = serde_json::from_value(found).unwrap();
    let (s, notes) = plan(&found, &serde_json::from_value(now).unwrap());
    let all = [
        &s.dongle,
        &s.ais_dongle,
        &s.aircraft_port,
        &s.ais_port,
        &s.receiver,
    ];
    let all: Vec<_> = all
        .iter()
        .map(|v| if v.is_empty() { "-" } else { v })
        .collect();
    (all.join(" "), notes.join(" "))
}

#[test]
fn receivers_get_their_jobs() {
    let aero = json!([{"port": "COM7", "kind": "aerobits"}]);
    for (what, found, now, want, note) in [
        (
            "one dongle",
            json!({"dongles": ["00000001"]}),
            json!({}),
            "- - - - -",
            "",
        ),
        (
            "two labelled",
            json!({"dongles": ["00000162", "00001090"]}),
            json!({}),
            "00001090 00000162 - - -",
            "",
        ),
        (
            "162 inside a longer number",
            json!({"dongles": ["77162901"]}),
            json!({}),
            "- - - - -",
            "",
        ),
        (
            "one for ships and another",
            json!({"dongles": ["AIS1", "00000001"]}),
            json!({}),
            "00000001 AIS1 - - -",
            "",
        ),
        (
            "two unlabelled",
            json!({"dongles": ["00000001", "00000002"]}),
            json!({}),
            "- - - - -",
            "choose the one with the 1090 MHz antenna",
        ),
        (
            "the same serial twice",
            json!({"dongles": ["1", "1"]}),
            json!({}),
            "- - - - -",
            "same serial number",
        ),
        (
            "two without a serial",
            json!({"dongles": ["", ""]}),
            json!({}),
            "- - - - -",
            "can't be told apart",
        ),
        (
            "one without a serial, an Aerobits",
            json!({"dongles": [""], "serial": aero}),
            json!({}),
            "- - COM7 - -",
            "Aerobits on COM7",
        ),
        (
            "dongles unknown, an Aerobits",
            json!({"serial": aero}),
            json!({}),
            "- - COM7 - -",
            "couldn't list",
        ),
        (
            "only one for ships",
            json!({"dongles": ["00000162"]}),
            json!({}),
            "- 00000162 - - none",
            "only ships",
        ),
        (
            "a serial receiver chosen before",
            json!({"dongles": ["00000001"]}),
            json!({"aircraft_port": "COM7", "receiver": "serial"}),
            "- - COM7 - serial",
            "",
        ),
        (
            "the chosen dongle unplugged",
            json!({"dongles": [], "serial": [{"port": "COM7", "kind": "aircraft"}]}),
            json!({"dongle": "A1"}),
            "A1 - COM7 - -",
            "isn't plugged in",
        ),
        (
            "an Aerobits, and the other AIS-catcher's dongle",
            json!({"dongles": ["AIS1"], "serial": aero, "catcher": true}),
            json!({}),
            "- - COM7 - serial",
            "keeps its own",
        ),
        (
            "an AIS receiver",
            json!({"dongles": ["00000001"], "serial": [{"port": "COM8", "kind": "ais", "baud": "115200"}]}),
            json!({}),
            "- - - COM8 -",
            "",
        ),
        (
            "another AIS-catcher",
            json!({"dongles": ["AIS1", "00001090"], "catcher": true}),
            json!({}),
            "00001090 - - - -",
            "",
        ),
        (
            "only an Aerobits",
            json!({"dongles": [], "serial": aero}),
            json!({}),
            "- - COM7 - serial",
            "",
        ),
        (
            "an Aerobits, a dongle for ships",
            json!({"dongles": ["AIS1"], "serial": aero}),
            json!({}),
            "- AIS1 COM7 - serial",
            "",
        ),
        (
            "an Aerobits and a dAISy",
            json!({"dongles": [], "serial": aero, "daisy": ["COM5"]}),
            json!({}),
            "- - COM7 COM5 serial",
            "",
        ),
        (
            "a dAISy and an earlier choice",
            json!({"dongles": ["AIS1"], "daisy": ["COM5"]}),
            json!({"ais_port": "COM9", "dongle": "AIS1"}),
            "AIS1 - - COM9 -",
            "",
        ),
        (
            "a dAISy",
            json!({"dongles": ["00000001"], "daisy": ["COM5"]}),
            json!({}),
            "- - - COM5 -",
            "",
        ),
    ] {
        let (got, notes) = chosen(found, now);
        assert_eq!(got, want, "{what}");
        assert!(notes.contains(note), "{what}: {notes}");
    }
}

#[test]
fn dongles_are_known_by_their_windows_id() {
    let s = |id: &str| dongle_serial(id);
    assert_eq!(
        s("USB\\VID_0BDA&PID_2838\\00001090").as_deref(),
        Some("00001090")
    );
    assert_eq!(s("usb\\vid_0bda&pid_2832\\Ais-1").as_deref(), Some("Ais-1"));
    assert_eq!(s("USB\\VID_0BDA&PID_2838\\5&2a&0&3").as_deref(), Some(""));
    assert_eq!(
        s("USB\\VID_0BDA&PID_2838&MI_00\\00001090"),
        None,
        "a part of one"
    );
    assert_eq!(s("USB\\VID_16D0&PID_0B03\\1"), None);
}

// ------------------------------------------------------------------------------ the icon

#[test]
fn the_logs_tell_how_the_receivers_are() {
    let using = "rtlsdr: using device #0: Generic RTL2832U OEM (Realtek, 00001090)\nFound Rafael Micro R820T tuner\n";
    let name = "Generic RTL2832U OEM, Rafael Micro R820T";
    assert_eq!(dongle_in(using), (Dongle::Ok, name.into()));
    let gone = format!("{using}No supported RTLSDR devices found.\n");
    assert_eq!(dongle_in(&gone), (Dongle::Missing, String::new()));
    let again = format!("{gone}readsb starting up.\n");
    assert_eq!(dongle_in(&again).0, Dongle::Unknown);
    assert_eq!(dongle_in("").0, Dongle::Unknown);

    for (line, want) in [
        ("aircraft: reading COM7 at 921600 baud", Dongle::Ok),
        (
            "aircraft: can't open COM7 (gone); trying every 10 s",
            Dongle::Missing,
        ),
        (
            "aircraft: COM7 went away; trying again every 10 s",
            Dongle::Missing,
        ),
        (
            "aircraft: COM7 is an AIS receiver (ships), not an aircraft one",
            Dongle::Missing,
        ),
        (
            "aircraft: COM7 has sent nothing from a receiver yet; still listening",
            Dongle::Unknown,
        ),
    ] {
        assert_eq!(
            serial_in(&format!("aircraft: x\n{line}\nother\n")),
            want,
            "{line}"
        );
    }
    assert_eq!(mlat_in(""), "starting...");
    let log = "2026-12-27T09:40:23Z mlat: connected to the server at 192.0.2.10:40147
other
";
    assert_eq!(mlat_in(log), "connected to the server at 192.0.2.10:40147");
}

fn facts() -> Facts {
    let ini = [("uuid", UUID), ("gain", "auto")];
    Facts {
        service: Some("running".into()),
        ini: ini
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect(),
        feeder_log: "rtlsdr: using device #0: Generic (x)\n".into(),
        aircraft: Some(json!({"now": 99, "messages": 5, "aircraft": [{"lat": 1.0}, {}]})),
        now: 100.0,
        ..Facts::default()
    }
}

fn linked(beast: &str, mlat: &str) -> Value {
    let feed = |s: &str| json!({"state": s, "message": format!("m-{s}"), "since": 1});
    json!({"state": "linked", "linked": true, "server": "s", "uuid": UUID, "name": "Feeder & 2",
           "beast": feed(beast), "mlat": feed(mlat)})
}

fn shown(f: &Facts) -> Status {
    Status::of(f, &mut None)
}

#[test]
fn a_linked_feeder_is_green_only_when_connected() {
    let mut f = facts();
    f.ini_linked = true;
    for (beast, mlat, want) in [
        ("connected", "connected", Level::Green),
        ("connected", "waiting_location", Level::Green),
        ("connecting", "connected", Level::Amber),
        ("retrying", "connected", Level::Amber),
        ("waiting_local", "connected", Level::Amber),
        ("port_busy", "connected", Level::Amber),
        ("rejected", "connected", Level::Red),
        ("connected", "rejected", Level::Red),
    ] {
        f.link = Some(linked(beast, mlat));
        let s = shown(&f);
        assert_eq!(s.level, want, "{beast} {mlat}");
        assert_eq!(s.lines[2], format!("oceania.watch: m-{beast}"));
        assert_eq!(s.lines[4], format!("MLAT: m-{mlat}"));
        let account = &s.lines[5];
        if want == Level::Red {
            assert!(account.contains("link again") && s.words.contains("link again"));
        } else {
            assert_eq!(account, "Account: linked as Feeder & 2");
        }
    }
    f.link = Some(linked("connected", "connected"));
    assert_eq!(shown(&f).tip, "Oceania Feeder: OK - 2 aircraft");
    assert_eq!(shown(&f).lines[3], "Traffic: 2 aircraft (1 with position)");
    // the same, with one thing wrong
    type Change = fn(&mut Facts);
    let wrong: [(&str, Change, Level); 5] = [
        (
            "stopped",
            |f| f.service = Some("stopped".into()),
            Level::Red,
        ),
        ("not installed", |f| f.service = None, Level::Red),
        (
            "no dongle",
            |f| f.feeder_log = "No supported devices".into(),
            Level::Amber,
        ),
        ("old data", |f| f.now = 160.0, Level::Amber),
        ("oceania-feeder silent", |f| f.link = None, Level::Amber),
    ];
    for (what, change, want) in wrong {
        let mut g = f.clone();
        change(&mut g);
        assert_eq!(shown(&g).level, want, "{what}");
    }
    let link = f.link.as_mut().unwrap();
    link["name"] = json!("N".repeat(60));
    link["state"] = json!("waiting");
    link["user_code"] = json!("BCDF-GHJK");
    let s = shown(&f);
    assert_eq!(s.level, Level::Amber);
    assert!(s.lines[5].contains(&format!("as {}... - linking again", "N".repeat(40))));
    assert!(
        !format!("{s:?}").contains("BCDF"),
        "the code isn't put there"
    );
}

#[test]
fn an_unlinked_feeder_says_so_or_feeds_its_owners_server() {
    let mut f = facts();
    f.link = Some(json!({"state": "unlinked", "linked": false}));
    let s = shown(&f);
    assert_eq!(s.level, Level::Amber);
    assert!(s.lines[2].contains("Not linked to oceania.watch yet"));
    assert_eq!(s.lines[4], "MLAT: starts once this PC is linked");
    f.ini.insert("host".into(), "192.0.2.1".into());
    f.ini.insert("port".into(), "30004".into());
    f.own_connected = true;
    for (link, want) in [
        (json!({"state": "unlinked", "linked": false}), Level::Green),
        (json!({"state": "error", "linked": false}), Level::Green),
        (json!({"error": "x"}), Level::Green),
        (Value::Null, Level::Green),
        (json!({"state": "starting", "linked": false}), Level::Amber),
        (json!({"state": "waiting", "linked": false}), Level::Amber),
    ] {
        f.link = Some(link.clone()).filter(|l| !l.is_null());
        assert_eq!(shown(&f).level, want, "{link}");
    }
    f.own_connected = false;
    f.own_reachable = Some(false);
    let s = shown(&f);
    assert_eq!(s.level, Level::Amber);
    assert_eq!(
        s.lines[2],
        "Own server: not connected, server unreachable (192.0.2.1:30004)"
    );
    assert_eq!(s.lines[4], "MLAT: needs antenna position");
}

#[test]
fn a_serial_receiver_stands_in_for_the_dongle() {
    let mut f = facts();
    f.ini_linked = true;
    f.link = Some(linked("connected", "connected"));
    f.feeder_log.clear();
    f.ini.insert("receiver".into(), "serial".into());
    f.ini.insert("aircraft_port".into(), "COM7".into());
    f.aircraft_log = "aircraft: reading COM7 at 921600 baud\n".into();
    let s = shown(&f);
    assert_eq!((s.level, s.dongle), (Level::Green, Dongle::Ok));
    assert_eq!(s.lines[1], "Receiver: serial receiver on COM7");
    assert!(s.lines[4].contains("not with a serial receiver"));
    f.aircraft_log += "aircraft: COM7 went away; trying again every 10 s\n";
    let s = shown(&f);
    assert_eq!(s.level, Level::Amber);
    assert!(
        s.words.contains("serial receiver on COM7 was not found"),
        "{}",
        s.words
    );
}

#[test]
fn the_message_rate_comes_from_two_looks() {
    let mut f = facts();
    let mut before = None;
    Status::of(&f, &mut before);
    f.aircraft = Some(json!({"now": 102, "messages": 305, "aircraft": []}));
    f.now = 102.0;
    let s = Status::of(&f, &mut before);
    assert_eq!(
        s.lines[3],
        "Traffic: 0 aircraft (0 with position), 100 msg/s"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_users_pages_have_a_port_of_their_own() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let tray = Arc::new(Tray::new(
        dir.path().into(),
        dir.path().into(),
        port,
        1,
        Arc::new(Fake::default()),
    ));
    tokio::spawn(tray::serve(tray.clone()));
    wait_until(10, "the pages are served", || {
        tray.listening.load(Ordering::Relaxed)
    })
    .await;
    let own = tray.port();
    assert_ne!(own, port);
    let mut s = TcpStream::connect(("127.0.0.1", own)).await.unwrap();
    let ask =
        format!("GET /api/config HTTP/1.1\r\nHost: 127.0.0.1:{own}\r\nConnection: close\r\n\r\n");
    s.write_all(ask.as_bytes()).await.unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
}
