//! The local link endpoint (`link_api`) against the fake portal of `tests/link.rs`: the tray's
//! page starts the code flow, reads its state and cancels it over HTTP on 127.0.0.1. The token
//! and the device code never appear in an answer or in the log.

mod common;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use common::*;
use oceania_feeder::{
    config, link, link_api, log,
    status::{Reason, Shared, State},
    tunnel::{self, Kind, Options},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinHandle,
};

const NEW_UUID: &str = "11111111-2222-4333-8444-555555555555";
const NEW_TOKEN: &str = "adsbfeed_NEWlinkedTOKENxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
const DEVICE: &str = "dEvIcEcOdE-secret_0123456789abcdefghijklmnopq";
const DEVICE2: &str = "SeCoNdDeViCe-secret_9876543210zyxwvutsrqponm";
/// The tray's page in these tests.
const TRAY: &str = "http://127.0.0.1:8504";

/// The log of every test in this binary.
fn logs() -> Arc<Mutex<Vec<String>>> {
    static L: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    L.get_or_init(log::capture).clone()
}

fn started_with(device: &str, user_code: &str) -> Value {
    json!({
        "device_code": device,
        "user_code": user_code,
        "verification_uri": "https://my.localhost/link",
        "verification_uri_complete": format!("https://my.localhost/link?code={user_code}"),
        "expires_in": 3600,
        "interval": 0,
    })
}

fn started(user_code: &str) -> Value {
    started_with(DEVICE, user_code)
}

fn pending_poll() -> Value {
    json!({"error": "authorization_pending", "interval": 0})
}

fn collected() -> Value {
    json!({"feeder_uuid": NEW_UUID, "feeder_token": NEW_TOKEN, "feeder_name": "Windows feeder 2"})
}

fn options() -> link_api::Options {
    link_api::Options {
        origins: vec![TRAY.to_owned(), "http://localhost:8504".to_owned()],
        timing: link::Timing {
            min_interval: Duration::from_millis(50),
            code_grace: Duration::from_millis(100),
            reminder_every: Duration::from_secs(600),
        },
    }
}

/// An answer from the endpoint.
#[derive(Debug, Clone)]
struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {:?}", self))
    }

    fn state(&self) -> String {
        assert_eq!(self.status, 200, "{self:?}");
        self.json()["state"].as_str().unwrap_or("").to_owned()
    }
}

/// The endpoint with a fake portal behind it.
struct Endpoint {
    _dir: tempfile::TempDir,
    path: PathBuf,
    port: u16,
    api: ApiServer,
    /// The feed links' status the endpoint reports from; the tests set it.
    feeds: Shared,
    task: JoinHandle<()>,
    /// Every answer received, for the checks on secrets.
    answers: Mutex<Vec<Answer>>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn spawn_endpoint(port: u16, path: &Path, pki: &Pki) -> JoinHandle<()> {
    spawn_endpoint_with(port, path, pki, None)
}

fn spawn_endpoint_with(port: u16, path: &Path, pki: &Pki, feeds: Option<Shared>) -> JoinHandle<()> {
    let (path, tls) = (path.to_owned(), pki.tls());
    tokio::spawn(
        async move { link_api::serve(port, &path, &tls, feeds.as_ref(), &options()).await },
    )
}

impl Endpoint {
    /// `token`: whether the settings file is already linked (as feeder [`UUID`]).
    async fn start(token: Option<&str>) -> Endpoint {
        logs();
        let pki = Pki::new("test CA");
        let api = ApiServer::start(pki.acceptor(&["localhost"])).await;
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = config_file(dir.path(), &api.server_name(), token);
        let port = free_port();
        let feeds = Shared::new(&path, 1, 2);
        let task = spawn_endpoint_with(port, &path, &pki, Some(feeds.clone()));
        let e = Endpoint {
            _dir: dir,
            path,
            port,
            api,
            feeds,
            task,
            answers: Mutex::new(Vec::new()),
        };
        listening(e.port).await;
        e
    }

    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Sends raw bytes, returns the whole answer.
    async fn raw(&self, request: &str) -> Answer {
        let a = raw(self.port, request).await;
        self.answers.lock().unwrap().push(a.clone());
        a
    }

    /// A request as the tray's proxy sends it, with these headers after the request line.
    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let mut req = format!("{method} {path} HTTP/1.1\r\n");
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        if method == "POST" {
            req.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        req.push_str("\r\n");
        req.push_str(body);
        self.raw(&req).await
    }

    /// A request with the headers that pass the guards.
    async fn allowed(&self, method: &str, path: &str, body: &str) -> Answer {
        let host = self.host();
        let headers = [("Host", host.as_str()), ("X-Feeder", "1")];
        self.send(method, path, &headers, body).await
    }

    async fn get(&self) -> Answer {
        self.allowed("GET", "/api/link", "").await
    }

    async fn post(&self, path: &str, body: &str) -> Answer {
        self.allowed("POST", path, body).await
    }

    /// Starts linking (answered at once, before the code is there) and waits for the code.
    async fn start_and_wait(&self, body: &str) -> Value {
        let a = self.post("/api/link/start", body).await;
        assert_eq!(a.state(), "starting", "{}", a.body);
        self.wait_state("waiting").await
    }

    async fn wait_state(&self, state: &str) -> Value {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let a = self.get().await;
            if a.state() == state {
                return a.json();
            }
            assert!(
                std::time::Instant::now() < end,
                "timed out waiting for state {state}; last: {}",
                a.body
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn polls(&self) -> usize {
        self.api
            .requests()
            .iter()
            .filter(|r| r.path == "/api/link/poll")
            .count()
    }

    fn starts(&self) -> Vec<Value> {
        self.api
            .requests()
            .iter()
            .filter(|r| r.path == "/api/link/start")
            .map(|r| r.body.clone())
            .collect()
    }

    /// Neither secret is in any answer so far, nor in the log.
    fn assert_no_secrets(&self) {
        for a in self.answers.lock().unwrap().iter() {
            let all = format!("{}{}", a.head, a.body);
            for secret in [
                DEVICE,
                DEVICE2,
                NEW_TOKEN,
                TOKEN,
                "adsbfeed_",
                "device_code",
            ] {
                assert!(!all.contains(secret), "{secret} in an answer: {all}");
            }
        }
        assert_log_has_no_secrets();
    }

    /// Nothing the endpoint said is written for a command line.
    fn assert_plain_words(&self) {
        for a in self.answers.lock().unwrap().iter() {
            for cli in [
                "oceania-feeder",
                "sudo",
                "`",
                "Ctrl-C",
                "settings file",
                "--",
            ] {
                assert!(!a.body.contains(cli), "{cli:?} in an answer: {}", a.body);
            }
        }
    }
}

fn assert_log_has_no_secrets() {
    for line in logs().lock().unwrap().iter() {
        for secret in [DEVICE, DEVICE2, &NEW_TOKEN[12..], &TOKEN[12..]] {
            assert!(!line.contains(secret), "{secret} in the log: {line}");
        }
        // The code shown to the user is for the page, not the log.
        for code in ["BCDF-GHJK", "LMNP-QRST", "?code="] {
            assert!(!line.contains(code), "a user code in the log: {line}");
        }
    }
}

/// Waits until something listens on the port, for at most 5 s.
async fn listening(port: u16) {
    wait_until(5, "the endpoint to listen", || {
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    })
    .await;
}

async fn raw(port: u16, request: &str) -> Answer {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(40), s.read_to_end(&mut buf))
        .await
        .expect("the endpoint answers")
        .unwrap();
    let text = String::from_utf8(buf).unwrap();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("no answer: {text:?}"));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or_else(|| panic!("no status: {head:?}"));
    Answer {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_whole_flow_links_and_never_shows_the_token_or_device_code() {
    let e = Endpoint::start(None).await;
    let first = e.get().await;
    assert_eq!(first.state(), "unlinked");
    assert_eq!(first.json()["linked"], json!(false));
    assert_eq!(first.json()["server"], json!(e.api.server_name()));
    assert!(
        e.api.requests().is_empty(),
        "reading the state asks nothing"
    );

    e.api.reply(200, started("BCDF-GHJK"));
    e.api.repeat("/api/link/poll", 400, pending_poll());
    let j = e.start_and_wait("").await;
    assert_eq!(j["user_code"], json!("BCDF-GHJK"));
    assert_eq!(j["verification_uri"], json!("https://my.localhost/link"));
    assert_eq!(
        j["verification_uri_complete"],
        json!("https://my.localhost/link?code=BCDF-GHJK")
    );
    let left = j["expires_in"].as_u64().unwrap();
    assert!((3500..=3600).contains(&left), "expires_in {left}");
    assert_eq!(j["linked"], json!(false));
    // The same from GET, while the helper polls.
    let again = e.get().await.json();
    assert_eq!(again["state"], json!("waiting"));
    assert_eq!(again["user_code"], json!("BCDF-GHJK"));
    wait_until(5, "polling", || e.polls() >= 2).await;
    assert_eq!(e.starts().len(), 1);
    let kind = if cfg!(windows) { "windows" } else { "linux" };
    assert_eq!(
        e.starts()[0],
        json!({"feeder_kind": kind, "software": format!("oceania-feeder {}", env!("CARGO_PKG_VERSION"))}),
        "not linked, so nothing to replace"
    );
    for r in e.api.requests().iter().skip(1) {
        assert_eq!(r.body, json!({"device_code": DEVICE}));
    }

    // Approved on the website: the next poll collects the token.
    e.api.reply(200, collected());
    let linked = e.wait_state("linked").await;
    assert_eq!(linked["linked"], json!(true));
    assert_eq!(linked["uuid"], json!(NEW_UUID));
    assert_eq!(linked["name"], json!("Windows feeder 2"));
    assert_eq!(linked["server"], json!(e.api.server_name()));
    for gone in ["user_code", "verification_uri", "expires_in", "message"] {
        assert!(linked.get(gone).is_none(), "{gone} after linking: {linked}");
    }
    let cfg = config::load(&e.path).unwrap();
    assert_eq!(cfg.token.unwrap().expose(), NEW_TOKEN);
    assert_eq!(cfg.uuid.unwrap().to_string(), NEW_UUID);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&e.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "config mode {mode:o}");
    }
    let polls = e.polls();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.polls(), polls, "polling stops once linked");
    e.assert_no_secrets();
    assert!(
        logs()
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains(NEW_UUID) && l.contains("inked")),
        "the log says which feeder was linked"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_guard_refuses_with_403_and_nothing_reaches_the_server() {
    let e = Endpoint::start(None).await;
    let host = e.host();
    let other_port = format!("127.0.0.1:{}", e.port + 1);
    let refused: Vec<(&str, Vec<(&str, &str)>)> = vec![
        ("no X-Feeder", vec![("Host", &host)]),
        ("X-Feeder: 0", vec![("Host", &host), ("X-Feeder", "0")]),
        (
            "X-Feeder: true",
            vec![("Host", &host), ("X-Feeder", "true")],
        ),
        (
            "X-Feeder twice",
            vec![("Host", &host), ("X-Feeder", "1"), ("X-Feeder", "1")],
        ),
        ("no Host", vec![("X-Feeder", "1")]),
        (
            "a foreign Host (DNS rebinding)",
            vec![("Host", "evil.example"), ("X-Feeder", "1")],
        ),
        (
            "a foreign Host with our port",
            vec![("Host", "evil.example:30148"), ("X-Feeder", "1")],
        ),
        (
            "our address, another port",
            vec![("Host", &other_port), ("X-Feeder", "1")],
        ),
        ("no port", vec![("Host", "127.0.0.1"), ("X-Feeder", "1")]),
        (
            "Host twice",
            vec![("Host", &host), ("Host", "evil.example"), ("X-Feeder", "1")],
        ),
        (
            "a foreign Origin",
            vec![
                ("Host", &host),
                ("X-Feeder", "1"),
                ("Origin", "https://evil.example"),
            ],
        ),
        (
            "Origin: null",
            vec![("Host", &host), ("X-Feeder", "1"), ("Origin", "null")],
        ),
        (
            "the tray's address on another port",
            vec![
                ("Host", &host),
                ("X-Feeder", "1"),
                ("Origin", "http://127.0.0.1:9999"),
            ],
        ),
        (
            "two Origins",
            vec![
                ("Host", &host),
                ("X-Feeder", "1"),
                ("Origin", TRAY),
                ("Origin", "https://evil.example"),
            ],
        ),
    ];
    for (what, headers) in &refused {
        for (method, path) in [
            ("GET", "/api/link"),
            ("POST", "/api/link/start"),
            ("POST", "/api/link/cancel"),
            ("GET", "/nothing"),
        ] {
            let a = e.send(method, path, headers, "").await;
            assert_eq!(a.status, 403, "{what}: {method} {path}: {a:?}");
            assert_eq!(a.json(), json!({"error": "forbidden"}), "{what}");
        }
    }
    // A browser's preflight gets no permission: no CORS header is ever sent.
    let preflight = e
        .send(
            "OPTIONS",
            "/api/link/start",
            &[
                ("Host", &host),
                ("Origin", "https://evil.example"),
                ("Access-Control-Request-Method", "POST"),
                ("Access-Control-Request-Headers", "x-feeder"),
            ],
            "",
        )
        .await;
    assert_eq!(preflight.status, 403);
    // A refused request with a huge body is refused before the body is looked at.
    let a = e
        .raw(&format!(
            "POST /api/link/start HTTP/1.1\r\nHost: {host}\r\nContent-Length: 100000000\r\n\r\n"
        ))
        .await;
    assert_eq!(a.status, 403);
    assert!(e.api.requests().is_empty(), "nothing was relayed");
    assert_eq!(e.get().await.state(), "unlinked", "and no flow started");

    // Allowed: the tray's proxy (no Origin), the page's own origin, and `localhost`.
    let localhost = format!("localhost:{}", e.port);
    let upper = format!("LOCALHOST:{}", e.port);
    for headers in [
        vec![("Host", host.as_str()), ("X-Feeder", "1")],
        vec![("Host", &host), ("X-Feeder", "1"), ("Origin", TRAY)],
        vec![
            ("Host", &localhost),
            ("x-feeder", "1"),
            ("Origin", "http://localhost:8504"),
        ],
        vec![("host", &upper), ("X-FEEDER", "1")],
    ] {
        let a = e.send("GET", "/api/link", &headers, "").await;
        assert_eq!(a.status, 200, "{headers:?}: {a:?}");
    }
    for a in e.answers.lock().unwrap().iter() {
        let head = a.head.to_ascii_lowercase();
        assert!(!head.contains("access-control"), "CORS header: {head}");
        assert!(head.contains("content-type: application/json"), "{head}");
        assert!(head.contains("cache-control: no-store"), "{head}");
    }
    e.assert_no_secrets();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bodies_are_capped_and_only_the_three_routes_exist() {
    let e = Endpoint::start(None).await;
    let host = e.host();
    let head = format!("Host: {host}\r\nX-Feeder: 1\r\n");
    // Over 8 KiB: refused from the header alone.
    let a = e
        .raw(&format!(
            "POST /api/link/start HTTP/1.1\r\n{head}Content-Length: 8193\r\n\r\n{}",
            "x".repeat(8193)
        ))
        .await;
    assert_eq!(a.status, 413, "{a:?}");
    // No length to check: refused.
    let a = e
        .raw(&format!(
            "POST /api/link/start HTTP/1.1\r\n{head}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        ))
        .await;
    assert_eq!(a.status, 400, "{a:?}");
    // A header block that never ends.
    let a = e
        .raw(&format!(
            "GET /api/link HTTP/1.1\r\n{head}X-Filler: {}\r\n\r\n",
            "y".repeat(20000)
        ))
        .await;
    assert_eq!(a.status, 431, "{a:?}");
    for body in ["{", "[1]", "\"replace\"", "{\"replace\": \"yes\"}"] {
        let a = e.post("/api/link/start", body).await;
        assert_eq!(a.status, 400, "{body}: {a:?}");
        assert!(a.json()["error"].is_string());
    }
    assert_eq!(e.post("/api/link", "").await.status, 405);
    for (method, path) in [
        ("GET", "/api/link/start"),
        ("GET", "/api/link/cancel"),
        ("DELETE", "/api/link"),
    ] {
        assert_eq!(e.allowed(method, path, "").await.status, 405, "{path}");
    }
    for path in ["/", "/api", "/api/link/", "/api/link/poll", "/api/position"] {
        assert_eq!(e.allowed("GET", path, "").await.status, 404, "{path}");
    }
    assert_eq!(e.raw("nonsense\r\n\r\n").await.status, 400);
    assert!(e.api.requests().is_empty(), "nothing was relayed");
    assert_eq!(e.get().await.state(), "unlinked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_stops_a_waiting_flow_and_changes_nothing() {
    let e = Endpoint::start(None).await;
    let before = std::fs::read(&e.path).unwrap();
    // Nothing to cancel: fine.
    assert_eq!(e.post("/api/link/cancel", "").await.state(), "unlinked");
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.repeat("/api/link/poll", 400, pending_poll());
    e.start_and_wait("{}").await;
    wait_until(5, "polling", || e.polls() >= 1).await;
    let a = e.post("/api/link/cancel", "").await;
    assert!(a.json().get("user_code").is_none(), "{}", a.body);
    e.wait_state("unlinked").await;
    let polls = e.polls();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.polls(), polls, "polling stopped");
    assert_eq!(e.get().await.state(), "unlinked");
    assert_eq!(
        std::fs::read(&e.path).unwrap(),
        before,
        "settings untouched"
    );
    e.assert_no_secrets();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starting_twice_returns_the_code_already_waiting() {
    let e = Endpoint::start(None).await;
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.repeat("/api/link/poll", 400, pending_poll());
    // A second code would be given if it were asked for.
    e.api
        .repeat("/api/link/start", 200, started_with(DEVICE2, "LMNP-QRST"));
    let (a, b) = tokio::join!(e.post("/api/link/start", ""), e.post("/api/link/start", ""));
    let c = e.post("/api/link/start", "{\"replace\": true}").await;
    for x in [&a, &b, &c] {
        assert!(
            ["starting", "waiting"].contains(&x.state().as_str()),
            "{}",
            x.body
        );
        assert_eq!(x.json()["flow"], a.json()["flow"], "the same flow");
    }
    let w = e.wait_state("waiting").await;
    assert_eq!(w["user_code"], json!("BCDF-GHJK"));
    assert_eq!(w["flow"], a.json()["flow"]);
    let d = e.post("/api/link/start", "").await;
    assert_eq!(d.state(), "waiting", "{}", d.body);
    assert_eq!(d.json()["user_code"], json!("BCDF-GHJK"));
    wait_until(5, "polling", || e.polls() >= 2).await;
    assert_eq!(e.starts().len(), 1, "one code was asked for");
    e.assert_no_secrets();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starting_again_after_cancel_or_a_restart_gives_a_new_code() {
    let e = Endpoint::start(None).await;
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.repeat("/api/link/poll", 400, pending_poll());
    e.api
        .repeat("/api/link/start", 200, started_with(DEVICE2, "LMNP-QRST"));
    assert_eq!(e.start_and_wait("").await["user_code"], json!("BCDF-GHJK"));
    wait_until(5, "polling", || e.polls() >= 1).await;
    // Start straight after cancel, without waiting for it: the old flow ends first.
    e.post("/api/link/cancel", "").await;
    let a = e.post("/api/link/start", "").await;
    assert_eq!(a.state(), "starting", "{}", a.body);
    let w = e.wait_state("waiting").await;
    assert_eq!(w["user_code"], json!("LMNP-QRST"));
    assert_eq!(w["flow"], a.json()["flow"]);
    let before = e
        .api
        .requests()
        .iter()
        .rposition(|r| r.path == "/api/link/start")
        .unwrap();
    wait_until(5, "polling the new code", || {
        e.api.requests().len() >= before + 3
    })
    .await;
    for r in e.api.requests().iter().skip(before + 1) {
        assert_eq!(
            r.body,
            json!({"device_code": DEVICE2}),
            "the old code is not polled"
        );
    }

    // oceania-feeder restarts while waiting: the code is forgotten, nothing is linked, and the page
    // can start again.
    e.task.abort();
    wait_until(5, "the old endpoint is gone", || e.task.is_finished()).await;
    let polls = e.polls();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.polls(), polls, "the flow stopped with the endpoint");
    let pki = Pki::new("another CA, never used");
    let again = spawn_endpoint(e.port, &e.path, &pki);
    listening(e.port).await;
    let a = e.get().await;
    assert_eq!(a.state(), "unlinked", "{}", a.body);
    assert!(config::load(&e.path).unwrap().token.is_none());
    again.abort();
    e.assert_no_secrets();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn errors_are_plain_words_and_cancel_clears_them() {
    let e = Endpoint::start(None).await;
    // Denied on the website.
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.reply(400, json!({"error": "access_denied"}));
    assert_eq!(e.post("/api/link/start", "").await.status, 200);
    let j = e.wait_state("error").await;
    let words = j["message"].as_str().unwrap();
    assert!(words.contains("refused on the website"), "{words}");
    assert!(j.get("user_code").is_none());
    assert_eq!(j["linked"], json!(false));
    assert_eq!(e.post("/api/link/cancel", "").await.state(), "unlinked");
    assert_eq!(e.get().await.state(), "unlinked");

    // The server has no code flow: the answer to start says so.
    e.api.reply(404, json!({"error": "not found"}));
    assert_eq!(e.post("/api/link/start", "").await.state(), "starting");
    let j = e.wait_state("error").await;
    assert_eq!(j["code"], json!("server"), "{j}");
    // A link that is not on the server's domain is never shown.
    e.api.reply(
        200,
        json!({"device_code": DEVICE, "user_code": "BCDF-GHJK",
               "verification_uri": "https://evil.example/link", "expires_in": 3600, "interval": 0}),
    );
    e.post("/api/link/start", "").await;
    let j = e.wait_state("error").await;
    assert_eq!(j["code"], json!("server"), "{j}");
    assert!(!j.to_string().contains("evil.example"), "{j}");
    // Starting again after an error works.
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.repeat("/api/link/poll", 400, pending_poll());
    e.start_and_wait("").await;
    assert!(config::load(&e.path).unwrap().token.is_none());
    e.assert_no_secrets();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_linked_feeder_shows_its_uuid_and_replace_offers_to_keep_it() {
    let e = Endpoint::start(Some(TOKEN)).await;
    let j = e.get().await.json();
    assert_eq!(j["state"], json!("linked"));
    assert_eq!(j["linked"], json!(true));
    assert_eq!(j["uuid"], json!(UUID));
    assert!(j.get("name").is_none(), "the name is not known: {j}");

    e.api.reply(200, started("BCDF-GHJK"));
    e.api.repeat("/api/link/poll", 400, pending_poll());
    let a = e.start_and_wait("{\"replace\":true}").await;
    // Still linked (and feeding) as the old feeder while waiting.
    assert_eq!(a["linked"], json!(true));
    assert_eq!(a["uuid"], json!(UUID));
    assert_eq!(e.starts()[0]["replace_uuid"], json!(UUID));
    e.post("/api/link/cancel", "").await;
    e.wait_state("linked").await;

    // Without replace: a new feeder.
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.reply(400, pending_poll());
    e.api.reply(200, collected());
    assert_eq!(
        e.post("/api/link/start", "{\"replace\":false}")
            .await
            .state(),
        "starting"
    );
    wait_until(10, "linked as the new feeder", || {
        config::load(&e.path)
            .ok()
            .and_then(|c| c.uuid)
            .is_some_and(|u| u.to_string() == NEW_UUID)
    })
    .await;
    let j = e.wait_state("linked").await;
    assert_eq!(j["uuid"], json!(NEW_UUID));
    assert!(e.starts()[1].get("replace_uuid").is_none());
    e.assert_no_secrets();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settings_file_that_cannot_be_used_is_an_error_in_plain_words() {
    let e = Endpoint::start(None).await;
    std::fs::write(&e.path, format!("token = \"{NEW_TOKEN}\"\nserver = 5\n")).unwrap();
    let a = e.get().await;
    assert_eq!(a.state(), "error", "{}", a.body);
    assert_eq!(a.json()["code"], json!("settings"));
    assert!(
        a.json()["message"]
            .as_str()
            .unwrap()
            .contains("Link this computer again")
    );
    e.assert_plain_words();
    e.assert_no_secrets();
}

/// Stands in for readsb: sends to the Beast port, and connects again whenever it is dropped (as it
/// is when its data waited longer than `stale_local` for a link, on a busy computer).
fn readsb(port: u16) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)).await {
                let _ = s.write_all(b"\x1a1abcdefghijk").await;
                let _ = s.read(&mut [0; 64]).await;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
}

/// Inside `oceania-feeder run`: the endpoint listens on the config's `link_port`, `link.ini` follows
/// the link, and the running feed link uses the new token without a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_serves_the_endpoint_writes_link_ini_and_feeds_with_the_new_token() {
    logs();
    let pki = Pki::new("test CA");
    let api = ApiServer::start(pki.acceptor(&["localhost"])).await;
    let dir = tempfile::tempdir().unwrap();
    let (path, mut cfg) = config_file(dir.path(), &api.server_name(), None);
    cfg.uuid = None;
    cfg.link_port = Some(free_port());
    config::save(&path, &cfg).unwrap();
    let port = cfg.link_port.unwrap();
    let ini = dir.path().join("link.ini");
    let status = Shared::new(&path, cfg.beast_port, cfg.mlat_port);
    let task = tokio::spawn(tunnel::run(Options {
        config_path: path.clone(),
        state_dir: dir.path().join("state"),
        tls: pki.tls(),
        timing: fast(),
        status,
        link_ini: Some(ini.clone()),
        link_api: options(),
        map: Default::default(),
    }));
    let read_ini = || std::fs::read_to_string(&ini).unwrap_or_default();
    wait_until(5, "link.ini says not linked", || {
        read_ini() == "linked=0\r\n"
    })
    .await;

    // readsb is already connected to the local Beast port, waiting for a link.
    let _readsb = readsb(cfg.beast_port);

    let get = format!("GET /api/link HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Feeder: 1\r\n\r\n");
    listening(port).await;
    assert_eq!(raw(port, &get).await.state(), "unlinked");
    assert!(api.requests().is_empty());

    api.reply(200, started("BCDF-GHJK"));
    api.reply(400, pending_poll());
    api.reply(200, collected());
    let a = raw(
        port,
        &format!(
            "POST /api/link/start HTTP/1.1\r\nHost: localhost:{port}\r\nX-Feeder: 1\r\nOrigin: {TRAY}\r\nContent-Length: 0\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(a.state(), "starting", "{}", a.body);
    wait_until(10, "link.ini names the feeder", || {
        read_ini() == format!("linked=1\r\nuuid={NEW_UUID}\r\n")
    })
    .await;
    assert!(!read_ini().contains("adsbfeed_"));
    let linked = raw(port, &get).await;
    assert_eq!(linked.state(), "linked");
    assert_eq!(linked.json()["uuid"], json!(NEW_UUID));
    assert!(!linked.body.contains("adsbfeed_"));
    // The feed link dials with the new token (this fake portal refuses it; that it was tried
    // with the token is the point).
    wait_until(10, "the Beast link uses the new token", || {
        api.requests().iter().any(|r| {
            r.path == "/feed/beast"
                && r.authorization.as_deref() == Some(&format!("Bearer {NEW_TOKEN}"))
        })
    })
    .await;
    // Only link.ini, the settings and the state directory: no temporary files left.
    let mut names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["feeder.toml", "link.ini", "state"]);
    task.abort();
    assert_log_has_no_secrets();
}

#[test]
fn link_ini_never_holds_the_token() {
    let linked = config::Config {
        token: config::Token::parse(TOKEN),
        uuid: Some(UUID.parse().unwrap()),
        ..Default::default()
    };
    assert_eq!(
        link_api::link_ini(&linked),
        format!("linked=1\r\nuuid={UUID}\r\n")
    );
    // A UUID without a token (or the reverse) is not a link.
    for c in [
        config::Config::default(),
        config::Config {
            token: None,
            ..linked.clone()
        },
        config::Config {
            uuid: None,
            ..linked.clone()
        },
    ] {
        assert_eq!(link_api::link_ini(&c), "linked=0\r\n");
    }
}

/// `start` never waits for the server; the page polls `GET /api/link`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_answers_at_once_while_the_server_is_slow() {
    let e = Endpoint::start(None).await;
    // The server asks to wait half a minute before it gives a code.
    e.api.reply_with(
        429,
        vec![("retry-after", "30".to_owned())],
        json!({"error": "rate limited"}),
    );
    let began = std::time::Instant::now();
    let a = e.post("/api/link/start", "").await;
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "start took {:?}",
        began.elapsed()
    );
    assert_eq!(a.state(), "starting", "{}", a.body);
    assert!(a.json()["flow"].is_string(), "{}", a.body);
    assert_eq!(e.get().await.state(), "starting");
    // Cancel is as quick, and leaves nothing running.
    let began = std::time::Instant::now();
    let a = e.post("/api/link/cancel", "").await;
    assert!(began.elapsed() < Duration::from_secs(2));
    assert!(
        ["cancelling", "unlinked"].contains(&a.state().as_str()),
        "{}",
        a.body
    );
    let j = e.wait_state("unlinked").await;
    assert_eq!(j["last"]["result"], json!("cancelled"));
    assert!(j.get("flow").is_none(), "{j}");
    e.assert_no_secrets();
}

/// How the last flow ended, with an id that changes with every flow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_answer_says_how_the_last_flow_ended() {
    let e = Endpoint::start(None).await;
    assert!(e.get().await.json().get("last").is_none(), "no flow yet");

    // Denied on the website.
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.reply(400, json!({"error": "access_denied"}));
    let a = e.post("/api/link/start", "").await.json();
    let first = a["flow"].as_str().unwrap().to_owned();
    let j = e.wait_state("error").await;
    assert_eq!(j["code"], json!("denied"));
    assert_eq!(j["last"]["result"], json!("denied"));
    assert_eq!(j["last"]["id"], json!(first));
    assert!(j["last"]["at"].as_u64().unwrap() > 1_700_000_000);
    assert!(j.get("flow").is_none(), "nothing is running: {j}");
    // Clearing the error keeps the outcome.
    let j = e.post("/api/link/cancel", "").await.json();
    assert_eq!(j["state"], json!("unlinked"));
    assert_eq!(j["last"]["result"], json!("denied"));

    // Cancelled by the user.
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.repeat("/api/link/poll", 400, pending_poll());
    let a = e.post("/api/link/start", "").await.json();
    let second = a["flow"].as_str().unwrap().to_owned();
    assert_ne!(first, second, "each flow has its own id");
    let w = e.wait_state("waiting").await;
    assert_eq!(w["flow"], json!(second));
    assert_eq!(w["last"]["id"], json!(first), "the last one that ended");
    e.post("/api/link/cancel", "").await;
    let j = e.wait_state("unlinked").await;
    assert_eq!(j["last"]["result"], json!("cancelled"));
    assert_eq!(j["last"]["id"], json!(second));

    // Never approved: the helper gives up after its last code.
    // (Covered for `expired` by the code's lifetime: 24 codes of 0 seconds each.)
    let mut expiring = started("BCDF-GHJK");
    expiring["expires_in"] = json!(0);
    e.api.repeat("/api/link/start", 200, expiring);
    e.post("/api/link/start", "").await;
    let j = e.wait_state("error").await;
    assert_eq!(j["code"], json!("expired"));
    assert_eq!(j["last"]["result"], json!("expired"));

    // Linked.
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.reply(200, collected());
    let a = e.post("/api/link/start", "").await.json();
    let fourth = a["flow"].as_str().unwrap().to_owned();
    let j = e.wait_state("linked").await;
    assert_eq!(j["last"]["result"], json!("linked"));
    assert_eq!(j["last"]["id"], json!(fourth));
    assert_eq!(j["last"]["replaced"], json!(false));
    assert!(j.get("code").is_none() && j.get("message").is_none(), "{j}");

    // A restarted helper has no last flow and other ids.
    e.task.abort();
    wait_until(5, "the old endpoint is gone", || e.task.is_finished()).await;
    let pki = Pki::new("another CA, never used");
    let again = spawn_endpoint(e.port, &e.path, &pki);
    listening(e.port).await;
    let j = e.get().await.json();
    assert_eq!(j["state"], json!("linked"));
    assert!(j.get("last").is_none(), "{j}");
    again.abort();
    e.assert_no_secrets();
}

/// Every error has a code, and words for someone without a terminal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn errors_carry_a_code_and_words_for_a_windows_user() {
    let e = Endpoint::start(None).await;
    type Script<'a> = Box<dyn Fn() + 'a>;
    let cases: Vec<(&str, Script)> = vec![
        (
            "denied",
            Box::new(|| {
                e.api.reply(200, started("BCDF-GHJK"));
                e.api.reply(400, json!({"error": "access_denied"}));
            }),
        ),
        (
            "rate_limited",
            Box::new(|| {
                e.api.reply_with(
                    429,
                    vec![("retry-after", "900".to_owned())],
                    json!({"error": "rate limited"}),
                )
            }),
        ),
        (
            "busy",
            Box::new(|| {
                e.api.reply_with(
                    503,
                    vec![("retry-after", "900".to_owned())],
                    json!({"error": "busy"}),
                )
            }),
        ),
        (
            "blocked",
            Box::new(|| {
                e.api.reply_with(
                    403,
                    vec![("cf-ray", "abc".to_owned())],
                    json!({"error": "forbidden"}),
                )
            }),
        ),
        (
            "server",
            Box::new(|| e.api.reply(404, json!({"error": "not found"}))),
        ),
        (
            "server",
            Box::new(|| e.api.reply(200, json!({"nonsense": true}))),
        ),
        (
            "server",
            Box::new(|| {
                e.api.reply(200, started("BCDF-GHJK"));
                e.api.reply(
                    200,
                    json!({"feeder_uuid": NEW_UUID, "feeder_token": "not a token", "feeder_name": "x"}),
                );
            }),
        ),
    ];
    for (code, script) in &cases {
        script();
        e.post("/api/link/start", "").await;
        let j = e.wait_state("error").await;
        assert_eq!(j["code"], json!(code), "{j}");
        let words = j["message"].as_str().unwrap();
        assert!(words.len() > 20 && words.ends_with('.'), "{words}");
        if *code == "rate_limited" {
            assert_eq!(j["retry_after"], json!(900), "{j}");
            assert!(words.contains("15 minutes"), "{words}");
        }
        assert_eq!(e.post("/api/link/cancel", "").await.state(), "unlinked");
    }
    // The server can't be reached at all.
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config_file(dir.path(), &format!("localhost:{}", free_port()), None);
    std::fs::copy(&path, &e.path).unwrap();
    e.post("/api/link/start", "").await;
    let j = e.wait_state("error").await;
    assert_eq!(j["code"], json!("network"), "{j}");
    e.post("/api/link/cancel", "").await;
    // Settings that can't be used.
    std::fs::write(&e.path, format!("token = \"{NEW_TOKEN}\"\nserver = 5\n")).unwrap();
    let j = e.get().await.json();
    assert_eq!(j["state"], json!("error"));
    assert_eq!(j["code"], json!("settings"), "{j}");
    e.assert_no_secrets();
    e.assert_plain_words();
}

/// The page is told whether the running flow offers to keep the feeder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_flow_says_whether_it_replaces() {
    let e = Endpoint::start(Some(TOKEN)).await;
    e.api.reply(200, started("BCDF-GHJK"));
    e.api.repeat("/api/link/poll", 400, pending_poll());
    let a = e.post("/api/link/start", "{\"replace\":true}").await.json();
    assert_eq!(a["replace"], json!(true), "{a}");
    assert_eq!(e.wait_state("waiting").await["replace"], json!(true));
    // A second start doesn't change the one that is running.
    let b = e.post("/api/link/start", "").await.json();
    assert_eq!(b["replace"], json!(true), "{b}");
    assert_eq!(b["flow"], a["flow"]);
    e.post("/api/link/cancel", "").await;
    let j = e.wait_state("linked").await;
    assert!(j.get("replace").is_none(), "{j}");
    e.assert_no_secrets();
}

/// `link.ini` goes into a folder of its own, made if missing, by a new file renamed
/// over the old one.
#[test]
fn link_ini_is_written_into_the_state_folder() {
    let dir = tempfile::tempdir().unwrap();
    let ini = dir.path().join("state").join("link.ini");
    link_api::write_link_ini(&ini, "linked=0\r\n").unwrap();
    link_api::write_link_ini(&ini, "linked=1\r\n").unwrap();
    assert_eq!(std::fs::read_to_string(&ini).unwrap(), "linked=1\r\n");
    let names: Vec<_> = std::fs::read_dir(ini.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["link.ini"]);
}

/// When linked, the answer carries each feed's state in words for the page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_linked_feeder_shows_the_state_of_each_feed() {
    let e = Endpoint::start(Some(TOKEN)).await;
    let wait = Duration::from_secs(120);
    let feeds = || async {
        let j = e.get().await.json();
        assert_eq!(j["state"], json!("linked"), "{j}");
        for k in ["beast", "mlat"] {
            assert!(j[k]["message"].as_str().unwrap().ends_with('.'), "{j}");
            assert!(j[k]["since"].as_u64().unwrap() > 1_700_000_000, "{j}");
        }
        (
            j["beast"]["state"].as_str().unwrap().to_owned(),
            j["mlat"]["state"].as_str().unwrap().to_owned(),
            j["beast"]["message"].as_str().unwrap().to_owned(),
        )
    };
    assert_eq!(feeds().await.0, "starting");

    e.feeds
        .set(Kind::Beast, State::Connected, "Connected to x.");
    e.feeds.waiting_because(
        Kind::Mlat,
        "MLAT is waiting for this feeder's location: set it at https://my.localhost (your feeder → Set location).",
        wait,
        Some(Reason::WaitingLocation),
    );
    let (beast, mlat, _) = feeds().await;
    assert_eq!(
        (beast.as_str(), mlat.as_str()),
        ("connected", "waiting_location")
    );

    // The token is refused: the page offers to link again. The link's own words are for the
    // command line and stay out of the answer.
    e.feeds.waiting_because(
        Kind::Beast,
        "The server doesn't accept this feeder's sign-in. Sign in again: run `oceania-feeder link`.",
        wait,
        Some(Reason::Rejected),
    );
    e.feeds.waiting_because(
        Kind::Mlat,
        "This feeder is waiting for approval.",
        wait,
        Some(Reason::WaitingApproval),
    );
    let (beast, mlat, words) = feeds().await;
    assert_eq!(
        (beast.as_str(), mlat.as_str()),
        ("rejected", "waiting_approval")
    );
    assert!(words.contains("Link this computer again"), "{words}");
    // Still refused while the next attempt is on its way.
    e.feeds
        .connecting(Kind::Beast, "Connecting to x.", Some(Reason::Rejected));
    assert_eq!(feeds().await.0, "rejected");

    e.feeds
        .set(Kind::Beast, State::Connecting, "Connecting to x.");
    assert_eq!(feeds().await.0, "connecting");
    e.feeds.waiting(
        Kind::Beast,
        "No answer from x. The internet connection may be down.",
        wait,
    );
    let (beast, _, words) = feeds().await;
    assert_eq!(beast, "retrying");
    assert_eq!(
        words,
        "No answer from x. The internet connection may be down."
    );
    e.feeds.waiting(
        Kind::Beast,
        "The server at x doesn't offer feeding (404 Not Found). Check `server` in the settings file.",
        wait,
    );
    let (beast, _, words) = feeds().await;
    assert_eq!(beast, "retrying");
    assert!(words.contains("tried again automatically"), "{words}");
    e.feeds
        .set(Kind::Beast, State::WaitingForLocal, "Waiting for readsb.");
    assert_eq!(feeds().await.0, "waiting_local");
    e.feeds.set(
        Kind::Beast,
        State::PortBusy,
        "Port 127.0.0.1:1 is already in use: run `sudo ss -ltnp`.",
    );
    assert_eq!(feeds().await.0, "port_busy");
    e.assert_no_secrets();
    e.assert_plain_words();

    // Not linked: no feeds to speak of.
    let u = Endpoint::start(None).await;
    let j = u.get().await.json();
    assert!(j.get("beast").is_none() && j.get("mlat").is_none(), "{j}");
}

/// Inside `oceania-feeder run`: the server refuses the token (the owner removed the
/// feeder on the website), the page shows `rejected`, and linking again from the page is all it
/// takes: the new token is used at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_token_reads_rejected_and_linking_again_feeds_with_the_new_one() {
    logs();
    let pki = Pki::new("test CA");
    let api = ApiServer::start(pki.acceptor(&["localhost"])).await;
    api.repeat("/feed/beast", 401, json!({"error": "invalid token"}));
    api.repeat("/api/link/start", 200, started("BCDF-GHJK"));
    api.repeat("/api/link/poll", 200, collected());
    let dir = tempfile::tempdir().unwrap();
    let (path, mut cfg) = config_file(dir.path(), &api.server_name(), Some(TOKEN));
    cfg.link_port = Some(free_port());
    config::save(&path, &cfg).unwrap();
    let port = cfg.link_port.unwrap();
    let task = tokio::spawn(tunnel::run(Options {
        config_path: path.clone(),
        state_dir: dir.path().join("state"),
        tls: pki.tls(),
        timing: fast(),
        status: Shared::new(&path, cfg.beast_port, cfg.mlat_port),
        link_ini: None,
        link_api: options(),
        map: Default::default(),
    }));
    let _readsb = readsb(cfg.beast_port);
    listening(port).await;
    let get = format!("GET /api/link HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Feeder: 1\r\n\r\n");
    let mut bodies = Vec::new();
    let end = std::time::Instant::now() + Duration::from_secs(10);
    let j = loop {
        let a = raw(port, &get).await;
        bodies.push(a.body.clone());
        let j = a.json();
        if j["beast"]["state"] == json!("rejected") {
            break j;
        }
        assert!(std::time::Instant::now() < end, "never rejected: {j}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        j["state"],
        json!("linked"),
        "the settings still hold the link"
    );
    assert_eq!(j["uuid"], json!(UUID));
    assert!(
        j["beast"]["message"]
            .as_str()
            .unwrap()
            .contains("Link this computer again"),
        "{j}"
    );

    // Link again from the page; nobody edits a file.
    let a = raw(
        port,
        &format!("POST /api/link/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Feeder: 1\r\nContent-Length: 0\r\n\r\n"),
    )
    .await;
    bodies.push(a.body.clone());
    assert_eq!(a.state(), "starting", "{}", a.body);
    // fast() makes the wait after a refused token 30 s: the new one doesn't wait for it.
    wait_until(5, "the Beast link uses the new token", || {
        api.requests().iter().any(|r| {
            r.path == "/feed/beast"
                && r.authorization.as_deref() == Some(&format!("Bearer {NEW_TOKEN}"))
        })
    })
    .await;
    let j = raw(port, &get).await;
    bodies.push(j.body.clone());
    let j = j.json();
    assert_eq!(j["last"]["result"], json!("linked"), "{j}");
    assert_eq!(j["uuid"], json!(NEW_UUID));
    for b in bodies {
        for bad in ["adsbfeed_", "oceania-feeder", "sudo", "`"] {
            assert!(!b.contains(bad), "{bad:?} in {b}");
        }
    }
    task.abort();
    assert_log_has_no_secrets();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_network_view_asks_the_server_with_the_token_and_never_shows_it() {
    let e = Endpoint::start(Some(TOKEN)).await;
    e.api.repeat(
        "/feed/around/ships?nm=50",
        200,
        json!({"ships": [{"mmsi": 503123456, "lat": -33.85, "lon": 151.21}]}),
    );
    let a = e.allowed("GET", "/api/around/ships?nm=50", "").await;
    assert_eq!(a.status, 200, "{a:?}");
    assert_eq!(a.json()["ships"][0]["mmsi"], json!(503123456));
    // kept 2 s: asked again at once, the server isn't
    let b = e.allowed("GET", "/api/around/ships?nm=50", "").await;
    assert_eq!(b.status, 200);
    let asked: Vec<_> = e
        .api
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/feed/around/"))
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].path, "/feed/around/ships?nm=50");
    assert_eq!(
        asked[0].authorization.as_deref(),
        Some(format!("Bearer {TOKEN}").as_str())
    );

    // the server's refusals become plain words; nothing else of its answer is passed on
    e.api.repeat(
        "/feed/around/drones?nm=100",
        409,
        json!({"error": "set this feeder's location"}),
    );
    let c = e.allowed("GET", "/api/around/drones", "").await;
    assert_eq!(c.status, 409);
    assert!(
        c.json()["error"]
            .as_str()
            .unwrap()
            .contains("location on oceania.watch")
    );
    e.api
        .repeat("/feed/around/aircraft?nm=100", 403, json!({"error": "x"}));
    let d = e.allowed("GET", "/api/around/aircraft", "").await;
    assert_eq!(d.status, 403);
    assert!(d.json()["error"].as_str().unwrap().contains("sends data"));

    // bad kinds and radii never reach the server
    let n = e.api.requests().len();
    assert_eq!(e.allowed("GET", "/api/around/boats", "").await.status, 404);
    assert_eq!(
        e.allowed("GET", "/api/around/ships?nm=900", "")
            .await
            .status,
        400
    );
    assert_eq!(e.api.requests().len(), n);
    e.assert_no_secrets();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unlinked_feeder_has_no_network_view() {
    let e = Endpoint::start(None).await;
    let a = e.allowed("GET", "/api/around/ships", "").await;
    assert_eq!(a.status, 409);
    assert!(a.json()["error"].as_str().unwrap().contains("not linked"));
    assert!(
        e.api
            .requests()
            .iter()
            .all(|r| !r.path.starts_with("/feed/around/"))
    );
}
