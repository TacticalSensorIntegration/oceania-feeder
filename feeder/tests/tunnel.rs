//! The feed links against a local TLS WebSocket server with a test CA.

mod common;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use common::*;
use oceania_feeder::{
    config, log,
    status::{self, Shared, State},
    tls::Tls,
    tunnel::{self, Kind, Options},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinHandle,
};
use tokio_tungstenite::tungstenite::{Bytes, Message};

/// The log of every test in this binary.
fn logs() -> Arc<Mutex<Vec<String>>> {
    static L: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    L.get_or_init(log::capture).clone()
}

struct Helper {
    _dir: tempfile::TempDir,
    path: PathBuf,
    cfg: config::Config,
    status: Shared,
    task: JoinHandle<()>,
}

impl Helper {
    fn start(server: &str, token: Option<&str>, tls: Tls) -> Helper {
        Helper::start_with(server, token, tls, fast())
    }

    fn start_with(
        server: &str,
        token: Option<&str>,
        tls: Tls,
        timing: oceania_feeder::backoff::Timing,
    ) -> Helper {
        logs();
        let dir = tempfile::tempdir().unwrap();
        let (path, cfg) = config_file(dir.path(), server, token);
        let status = Shared::new(&path, cfg.beast_port, cfg.mlat_port);
        let task = tokio::spawn(tunnel::run(Options {
            config_path: path.clone(),
            state_dir: dir.path().join("state"),
            tls,
            timing,
            status: status.clone(),
            link_ini: None,
            link_api: Default::default(),
            map: Default::default(),
        }));
        Helper {
            _dir: dir,
            path,
            cfg,
            status,
            task,
        }
    }

    fn link(&self, kind: Kind) -> status::Link {
        self.status.snapshot().link(kind).clone()
    }

    async fn local(&self, kind: Kind) -> TcpStream {
        let port = kind.port(&self.cfg);
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match TcpStream::connect(("127.0.0.1", port)).await {
                Ok(s) => return s,
                Err(e) => {
                    assert!(Instant::now() < end, "local port {port}: {e}");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        }
    }

    async fn wait_state(&self, kind: Kind, state: State) {
        wait_until(10, &format!("{kind:?} {state:?}"), || {
            self.link(kind).state == state
        })
        .await;
    }

    async fn wait_message(&self, kind: Kind, words: &str) -> status::Link {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let l = self.link(kind);
            if l.message.contains(words)
                || l.last_error.as_deref().is_some_and(|e| e.contains(words))
            {
                return l;
            }
            assert!(
                Instant::now() < end,
                "waiting for {words:?}; status is {:?}",
                l.message
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The helper is still running (it never exits on its own).
    fn alive(&self) {
        assert!(!self.task.is_finished(), "oceania-feeder's run loop ended");
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.task.abort();
        // Nothing of the token beyond its first 12 characters is ever in the status.
        let json = serde_json::to_string(&self.status.snapshot()).unwrap();
        assert!(
            !json.contains(&TOKEN[..13]),
            "status holds the token: {json}"
        );
    }
}

fn assert_no_token_in_logs() {
    for l in logs().lock().unwrap().iter() {
        assert!(!l.contains(&TOKEN[9..]), "token in log: {l}");
        assert!(!l.contains(&TOKEN[..13]), "token in log: {l}");
    }
}

/// The helper closes this local connection within `secs`.
async fn closed(local: &mut TcpStream, secs: u64) {
    let mut b = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(secs), local.read(&mut b))
        .await
        .expect("the local connection is closed in time");
    assert!(matches!(n, Ok(0) | Err(_)), "closed, not written to: {n:?}");
}

fn pseudo_random(n: usize) -> Vec<u8> {
    let mut x: u64 = 0x9e3779b97f4a7c15;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bytes_cross_both_ways_unchanged_with_the_token_over_verified_tls() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    h.wait_state(Kind::Beast, State::WaitingForLocal).await;
    // No WebSocket without a local connection.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(srv.st().tcp_connections, 0);

    let mut local = h.local(Kind::Beast).await;
    let up = pseudo_random(300_000);
    local.write_all(&up).await.unwrap();
    wait_until(10, "all bytes upstream", || {
        srv.st().received.len() >= up.len()
    })
    .await;
    {
        let s = srv.st();
        assert_eq!(s.received, up, "bytes arrive unchanged and in order");
        assert!(
            s.largest_message <= 16 * 1024,
            "messages ≤ 16 KiB: {}",
            s.largest_message
        );
        assert_eq!(s.texts, 0, "never text");
        assert_eq!(s.requests.len(), 1);
        let r = &s.requests[0];
        assert_eq!(r.path, "/feed/beast");
        assert_eq!(
            r.authorization.as_deref(),
            Some(format!("Bearer {TOKEN}").as_str())
        );
        assert_eq!(r.user_agent.as_deref(), Some(oceania_feeder::USER_AGENT));
        assert!(oceania_feeder::USER_AGENT.starts_with("oceania-feeder/"));
    }
    h.wait_state(Kind::Beast, State::Connected).await;

    let down = pseudo_random(40_000);
    for c in down.chunks(10_000) {
        assert!(srv.send(Message::Binary(Bytes::copy_from_slice(c))));
    }
    let mut got = vec![0u8; down.len()];
    tokio::time::timeout(Duration::from_secs(5), local.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, down);
    wait_until(5, "byte counts", || {
        let l = h.link(Kind::Beast);
        l.bytes_out == up.len() as u64 && l.bytes_in == down.len() as u64
    })
    .await;
    h.alive();
    assert_no_token_in_logs();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mlat_uses_its_own_path_and_port() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Mlat).await;
    local.write_all(b"{\"version\":3}\n").await.unwrap();
    wait_until(10, "handshake upstream", || {
        srv.st().received == b"{\"version\":3}\n"
    })
    .await;
    assert_eq!(srv.st().requests[0].path, "/feed/mlat");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn untrusted_certificate_is_refused_before_any_request() {
    let pki = Pki::new("test CA");
    let other = Pki::new("someone else's CA");
    let srv = FeedServer::start(other.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let _local = h.local(Kind::Beast).await;
    let l = h.wait_message(Kind::Beast, "identity").await;
    assert_eq!(l.state, State::Waiting);
    wait_until(10, "a second attempt", || srv.st().tcp_connections >= 2).await;
    let s = srv.st();
    assert!(
        s.requests.is_empty(),
        "no HTTP request (and no token) went out"
    );
    assert_eq!(s.upgraded, 0);
    drop(s);
    h.alive();
    assert_no_token_in_logs();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wrong_host_name_is_refused() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["feed.example.net"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let _local = h.local(Kind::Beast).await;
    let l = h.wait_message(Kind::Beast, "identity").await;
    assert!(
        l.last_error.unwrap().contains("name"),
        "says the name doesn't match"
    );
    assert!(srv.st().requests.is_empty());
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unauthorized_says_sign_in_again_and_waits_ten_minutes() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Reject {
        status: 401,
        headers: vec![("content-type", "application/json".into())],
        body: "{\"error\":\"invalid token\"}".into(),
    });
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let _local = h.local(Kind::Beast).await;
    let l = h.wait_message(Kind::Beast, "oceania-feeder link").await;
    assert_eq!(l.state, State::Waiting);
    assert_eq!(l.reason, Some(status::Reason::Rejected), "for the tray");
    // The reason is for the link endpoint only: `status --json` stays as it was.
    let json = serde_json::to_string(&h.status.snapshot()).unwrap();
    assert!(
        !json.contains("reason") && !json.contains("ejected"),
        "{json}"
    );
    let next = l.next_attempt.unwrap();
    // fast() makes the 10 minutes 30 s.
    assert!(
        next >= status::unix_now() + 25,
        "waits the unauthorized delay"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(srv.st().requests.len(), 1, "no retry before the wait");
    h.alive();
    assert_no_token_in_logs();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cloudflare_403_is_a_network_block_not_a_token_problem() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Reject {
        status: 403,
        headers: vec![
            ("server", "cloudflare".into()),
            ("cf-ray", "8f1e2d3c4b5a6978-SYD".into()),
            ("content-type", "text/html; charset=UTF-8".into()),
        ],
        body: "<!DOCTYPE html><title>Attention Required! | Cloudflare</title><h1>Sorry, you have been blocked</h1>".into(),
    });
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let _local = h.local(Kind::Beast).await;
    let l = h.wait_message(Kind::Beast, "country or network rule").await;
    assert_eq!(l.reason, None, "the token wasn't refused");
    let e = l.last_error.unwrap();
    assert!(
        !e.contains("link"),
        "not reported as a sign-in problem: {e}"
    );
    assert!(!e.contains('<'), "no HTML in the status: {e}");
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn awaiting_approval_4003_has_its_own_message_and_wait() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Close(4003, "awaiting approval"));
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Mlat).await;
    local.write_all(b"{}\n").await.unwrap();
    let l = h.wait_message(Kind::Mlat, "approv").await;
    assert_eq!(l.state, State::Waiting);
    assert_eq!(l.reason, Some(status::Reason::WaitingApproval));
    assert!(
        l.next_attempt.unwrap() >= status::unix_now() + 15,
        "waits the 4003 delay"
    );
    // The local connection is dropped with the WebSocket.
    closed(&mut local, 5).await;
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_location_4006_points_to_the_website_and_has_its_own_wait() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Close(
        4006,
        "set this feeder's location on the website",
    ));
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Mlat).await;
    local.write_all(b"{}\n").await.unwrap();
    let l = h.wait_message(Kind::Mlat, "location").await;
    assert_eq!(l.state, State::Waiting);
    assert_eq!(l.reason, Some(status::Reason::WaitingLocation));
    // The website is my.<the server's parent domain>; the test server is plain "localhost".
    assert_eq!(
        l.last_error.as_deref(),
        Some(
            "MLAT is waiting for this feeder's location: set it at https://my.localhost (your feeder → Set location)."
        ),
    );
    // Its own wait (2 minutes for real, 10 s here): shorter than the 401 one (30 s here), so
    // MLAT starts soon after the owner saves a location.
    let next = l.next_attempt.unwrap();
    let now = status::unix_now();
    assert!(
        next >= now + 5 && next <= now + 12,
        "waits the location delay: {} s",
        next.saturating_sub(now)
    );
    // The local connection is dropped with the WebSocket.
    closed(&mut local, 5).await;
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_mlat_handshake_1008_shows_the_reason_and_waits_long() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Close(
        1008,
        "handshake uuid\u{202e} does not match this feeder\u{7}",
    ));
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Mlat).await;
    local.write_all(b"{}\n").await.unwrap();
    let l = h
        .wait_message(Kind::Mlat, "the MLAT client's settings")
        .await;
    let e = l.last_error.clone().unwrap();
    assert!(
        e.contains("handshake uuid does not match this feeder"),
        "shows the server's reason: {e}"
    );
    assert!(
        !e.contains('\u{7}') && !e.contains('\u{202e}'),
        "no control or bidi characters: {e:?}"
    );
    assert!(
        !e.contains("oceania-feeder link"),
        "not a sign-in problem: {e}"
    );
    assert!(
        l.next_attempt.unwrap() >= status::unix_now() + 25,
        "waits the long (401/4001) delay"
    );
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_1008_on_beast_shows_the_reason_without_mlat_advice() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    // 123 bytes, the most a close frame carries: cut to 120 characters.
    const LONG: &str = "policy violation: xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxEND";
    srv.push(Reply::Close(1008, LONG));
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    let _ = local.write_all(&[0x1a, 0x31]).await;
    let l = h
        .wait_message(
            Kind::Beast,
            "The server refused the connection: policy violation",
        )
        .await;
    let e = l.last_error.unwrap();
    assert!(!e.contains("MLAT client"), "{e}");
    assert!(!e.contains("END"), "cut to 120 characters: {e}");
    assert!(e.contains(&"x".repeat(100)), "{e}");
    assert!(e.ends_with('.'), "a sentence: {e}");
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn too_slow_4005_says_so_and_reconnects_with_normal_backoff() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Close(4005, "too slow"));
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    let _ = local.write_all(&[0x1a, 0x31]).await;
    let l = h
        .wait_message(
            Kind::Beast,
            "The connection was too slow for the server; reconnecting.",
        )
        .await;
    assert!(
        l.next_attempt.is_none_or(|t| t <= status::unix_now() + 2),
        "normal backoff: {:?}",
        l.next_attempt
    );
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_close_code_and_status_gets_plain_words() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let cases: Vec<(Reply, &str)> = vec![
        (
            Reply::Close(4000, "replaced by a newer connection"),
            "Another copy",
        ),
        (Reply::Close(4001, "token revoked"), "oceania-feeder link"),
        (
            Reply::Close(1013, "upstream unavailable"),
            "isn't available",
        ),
        (Reply::Close(1001, "server shutting down"), "restarting"),
        (
            Reply::Reject {
                status: 503,
                headers: vec![("retry-after", "1".into())],
                body: "{}".into(),
            },
            "busy",
        ),
        (
            Reply::Reject {
                status: 404,
                headers: vec![],
                body: "{\"error\":\"not found\"}".into(),
            },
            "server",
        ),
    ];
    for (reply, words) in cases {
        srv.push(reply.clone());
        let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
        let mut local = h.local(Kind::Beast).await;
        let _ = local.write_all(&[0x1a, 0x31]).await;
        let l = h.wait_message(Kind::Beast, words).await;
        let shown = l.last_error.clone().unwrap_or(l.message.clone());
        assert!(
            !shown.contains("Error") && !shown.contains("Io("),
            "{reply:?}: {shown}"
        );
        h.alive();
    }
    assert_no_token_in_logs();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_listener_is_loopback_only_and_a_taken_port_is_explained() {
    let l = tunnel::bind_local(0).await.unwrap();
    assert!(l.local_addr().unwrap().ip().is_loopback());
    assert_eq!(l.local_addr().unwrap().ip().to_string(), "127.0.0.1");

    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let dir = tempfile::tempdir().unwrap();
    let (path, cfg) = config_file(dir.path(), &srv.server_name(), Some(TOKEN));
    let squatter = std::net::TcpListener::bind(("127.0.0.1", cfg.beast_port)).unwrap();
    let st = Shared::new(&path, cfg.beast_port, cfg.mlat_port);
    let task = tokio::spawn(tunnel::run(Options {
        config_path: path,
        state_dir: dir.path().join("state"),
        tls: pki.tls(),
        timing: fast(),
        status: st.clone(),
        link_ini: None,
        link_api: Default::default(),
        map: Default::default(),
    }));
    wait_until(10, "port busy", || {
        st.snapshot().beast.state == State::PortBusy
    })
    .await;
    let msg = st.snapshot().beast.message;
    assert!(msg.contains(&cfg.beast_port.to_string()), "{msg}");
    assert!(
        msg.contains("oceania-feeder"),
        "names the program to look for: {msg}"
    );
    // MLAT is unaffected, and once the port is free Beast listens.
    wait_until(5, "mlat listening", || {
        st.snapshot().mlat.state == State::WaitingForLocal
    })
    .await;
    drop(squatter);
    wait_until(10, "listening", || {
        st.snapshot().beast.state == State::WaitingForLocal
    })
    .await;
    assert!(!task.is_finished());
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn network_dns_and_server_errors_never_end_the_process() {
    let pki = Pki::new("test CA");
    // DNS failure.
    let h = Helper::start("no-such-host.invalid", Some(TOKEN), pki.tls());
    let _a = h.local(Kind::Beast).await;
    h.wait_message(Kind::Beast, "find").await;
    // Connection refused.
    let refused = format!("localhost:{}", free_port());
    let h2 = Helper::start(&refused, Some(TOKEN), pki.tls());
    let _b = h2.local(Kind::Beast).await;
    h2.wait_message(Kind::Beast, "refused").await;
    // A server that accepts TCP and says nothing.
    let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mute_name = format!("localhost:{}", mute.local_addr().unwrap().port());
    let h3 = Helper::start(&mute_name, Some(TOKEN), pki.tls());
    let _c = h3.local(Kind::Beast).await;
    h3.wait_message(Kind::Beast, "answer").await;
    // A server that closes every connection with an error after the upgrade.
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    for _ in 0..3 {
        srv.push(Reply::Close(1011, "internal error"));
    }
    let h4 = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    for _ in 0..3 {
        // Each time the WebSocket ends the local side is dropped, and readsb reconnects.
        let mut d = h4.local(Kind::Beast).await;
        let _ = d.write_all(b"x").await;
        closed(&mut d, 5).await;
    }
    wait_until(5, "three closes", || h4.link(Kind::Beast).reconnects >= 3).await;
    assert!(
        h4.link(Kind::Beast)
            .last_error
            .unwrap()
            .contains("code 1011")
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    for h in [&h, &h2, &h3, &h4] {
        h.alive();
    }

    // h: the network comes back (the config now names a working server) and it connects.
    let srv2 = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let mut c = config::load(&h.path).unwrap();
    c.server = srv2.server_name().parse().unwrap();
    config::save(&h.path, &c).unwrap();
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"back").await.unwrap();
    wait_until(10, "connected after recovery", || {
        srv2.st().received.ends_with(b"back")
    })
    .await;
    assert_no_token_in_logs();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn re_reads_the_config_after_link() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    // Not linked yet.
    let h = Helper::start(&srv.server_name(), None, pki.tls());
    let _local = h.local(Kind::Beast).await;
    h.wait_state(Kind::Beast, State::NotLinked).await;
    assert!(h.link(Kind::Beast).message.contains("oceania-feeder link"));
    // `link` writes a token: the helper uses it without a restart.
    let mut c = config::load(&h.path).unwrap();
    c.token = Some(config::Token::parse(TOKEN).unwrap());
    config::save(&h.path, &c).unwrap();
    wait_until(10, "connected with the new token", || {
        srv.st().upgraded >= 1
    })
    .await;

    // After a 401 the long wait is cut short by a new token.
    let srv2 = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv2.push(Reply::Reject {
        status: 401,
        headers: vec![],
        body: "{}".into(),
    });
    let h2 = Helper::start(&srv2.server_name(), Some(TOKEN), pki.tls());
    let _l2 = h2.local(Kind::Beast).await;
    h2.wait_message(Kind::Beast, "oceania-feeder link").await;
    let new_token = "adsbfeed_NEWtokenAfterLinkAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let mut c = config::load(&h2.path).unwrap();
    c.token = Some(config::Token::parse(new_token).unwrap());
    config::save(&h2.path, &c).unwrap();
    wait_until(10, "reconnected with the new token", || {
        srv2.st().upgraded >= 1
    })
    .await;
    h2.wait_state(Kind::Beast, State::Connected).await;
    assert_eq!(h2.link(Kind::Beast).reason, None, "no longer refused");
    assert_eq!(
        srv2.st().requests.last().unwrap().authorization.as_deref(),
        Some(format!("Bearer {new_token}").as_str())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pings_both_ways_and_a_silent_server_is_left() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"a").await.unwrap();
    h.wait_state(Kind::Beast, State::Connected).await;
    // Our pings go out; the server's are answered.
    wait_until(5, "our pings", || srv.st().pings >= 2).await;
    srv.send(Message::Ping(Bytes::from_static(b"hi")));
    wait_until(5, "pong", || srv.st().pongs >= 1).await;

    let srv2 = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv2.push(Reply::Silent);
    let h2 = Helper::start(&srv2.server_name(), Some(TOKEN), pki.tls());
    let mut l2 = h2.local(Kind::Beast).await;
    l2.write_all(b"a").await.unwrap();
    // silence is 1.5 s in fast(): the connection is given up, and the local side with it.
    closed(&mut l2, 5).await;
    assert!(
        h2.link(Kind::Beast)
            .last_error
            .unwrap_or_default()
            .contains("stopped answering")
    );
    // readsb reconnects: a new WebSocket.
    let mut l3 = h2.local(Kind::Beast).await;
    l3.write_all(b"b").await.unwrap();
    wait_until(10, "reconnect after silence", || srv2.st().upgraded >= 2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_server_cannot_make_memory_grow() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Silent);
    let mut t = fast();
    t.silence = Duration::from_secs(30);
    let h = Helper::start_with(&srv.server_name(), Some(TOKEN), pki.tls(), t);
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"a").await.unwrap();
    h.wait_state(Kind::Beast, State::Connected).await;
    // The server reads nothing: the helper must stop reading too, so the local writer blocks.
    let big = vec![0x55u8; 256 * 1024 * 1024];
    let r = tokio::time::timeout(Duration::from_secs(3), local.write_all(&big)).await;
    assert!(
        r.is_err(),
        "256 MiB went somewhere: the helper buffered it ({r:?})"
    );
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_newer_local_connection_replaces_the_older() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut first = h.local(Kind::Beast).await;
    first.write_all(b"one").await.unwrap();
    wait_until(10, "first", || srv.st().received == b"one").await;
    let mut second = h.local(Kind::Beast).await;
    closed(&mut first, 5).await;
    second.write_all(b"two").await.unwrap();
    wait_until(10, "second on a fresh WebSocket", || {
        srv.st().received.ends_with(b"two")
    })
    .await;
    assert!(
        srv.st().upgraded >= 2,
        "a new WebSocket for the new local stream"
    );
}

/// The server charges 64 bytes per message against its rate limit: a busy receiver's small
/// frames must go out batched, not one message each.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn small_frames_are_batched_into_few_messages() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"start").await.unwrap();
    wait_until(10, "connected", || srv.st().received == b"start").await;
    let before = srv.st().messages;
    // 2,000 Mode S short frames (16 bytes each) over about a second, 20 at a time.
    let frame = [
        0x1a, b'2', 0, 1, 2, 3, 4, 5, 0x80, 0x5d, 0x7c, 0x1e, 0x2f, 0x3a, 0x4b, 0x5c,
    ];
    let started = Instant::now();
    for _ in 0..100 {
        let burst: Vec<u8> = frame
            .iter()
            .copied()
            .cycle()
            .take(frame.len() * 20)
            .collect();
        local.write_all(&burst).await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let total = 5 + 2000 * frame.len();
    wait_until(10, "all frames", || srv.st().received.len() == total).await;
    let secs = started.elapsed().as_secs_f64();
    let messages = srv.st().messages - before;
    // At most one message per 50 ms (plus the edges), never one per frame or per write.
    let allowed = (secs / 0.05).ceil() as usize + 3;
    assert!(
        messages <= allowed,
        "{messages} messages in {secs:.2} s (allowed {allowed})"
    );
    assert!(srv.st().largest_message <= 16 * 1024);
}

/// A Beast connection that waited past the stale limit with data pending is dropped, not sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_waiting_beast_connection_is_dropped_not_sent() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    // The first attempt is told to wait 1 s; stale_local is 300 ms in fast().
    srv.push(Reply::Reject {
        status: 503,
        headers: vec![("retry-after", "1".into())],
        body: "{}".into(),
    });
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut old = h.local(Kind::Beast).await;
    old.write_all(b"old data").await.unwrap();
    closed(&mut old, 10).await;
    let mut fresh = h.local(Kind::Beast).await;
    fresh.write_all(b"new data").await.unwrap();
    wait_until(10, "fresh data", || srv.st().received == b"new data").await;
    assert_eq!(srv.st().upgraded, 1, "the old data never went out");
}

/// Data queued when the local program closes still reaches the server before the close.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn data_queued_at_local_close_is_sent_first() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"x").await.unwrap();
    wait_until(10, "connected", || srv.st().received == b"x").await;
    let data = pseudo_random(2_000_000);
    local.write_all(&data).await.unwrap();
    drop(local);
    wait_until(10, "everything", || {
        srv.st().received.len() == data.len() + 1
    })
    .await;
    assert_eq!(&srv.st().received[1..], &data[..]);
}

/// A server that answers pings but stops taking data is left after the silence limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_stops_taking_data_is_left() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::PingOnly);
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    let writer = tokio::spawn(async move {
        let chunk = vec![0x55u8; 65536];
        while local.write_all(&chunk).await.is_ok() {}
    });
    h.wait_message(Kind::Beast, "stopped taking").await;
    writer.abort();
    h.alive();
}

/// A local program that stops reading what the server sends is closed after the silence limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_program_that_stops_reading_is_closed() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"x").await.unwrap();
    wait_until(10, "connected", || srv.st().received == b"x").await;
    let srv2 = srv.clone();
    let flood = tokio::spawn(async move {
        while srv2.send(Message::Binary(Bytes::from(vec![0x55u8; 60_000]))) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    h.wait_message(Kind::Beast, "stopped reading").await;
    flood.abort();
    h.alive();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mlat_404_says_mlat_is_not_accepted_yet() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Reject {
        status: 404,
        headers: vec![],
        body: "{}".into(),
    });
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let _local = h.local(Kind::Mlat).await;
    let l = h.wait_message(Kind::Mlat, "doesn't accept MLAT yet").await;
    let e = l.last_error.unwrap();
    assert!(
        e.contains("Beast is unaffected") && !e.contains("settings"),
        "{e}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connection_reset_is_described_plainly() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Reset);
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"x").await.unwrap();
    let l = h.wait_message(Kind::Beast, "cut off").await;
    let e = l.last_error.unwrap();
    assert!(!e.contains("os error") && !e.contains("Os {"), "{e}");
    assert!(!e.contains("set up"), "not a setup failure: {e}");
}

/// Each unknown setting is warned about, not just the first (rate-limited per key).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_unknown_setting_is_warned_about() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut text = std::fs::read_to_string(&h.path).unwrap();
    text.push_str("zz_first_unknown = 1\nzz_second_unknown = 2\n");
    std::fs::write(&h.path, text).unwrap();
    let lines = logs();
    wait_until(10, "both warnings", || {
        let l = lines.lock().unwrap();
        l.iter().any(|x| x.contains("`zz_first_unknown`"))
            && l.iter().any(|x| x.contains("`zz_second_unknown`"))
    })
    .await;
}

/// The token is refused, the local program is dropped with the connection, and a new token
/// arrives (linked again) before the program is back: the new token is tried at once, not
/// after the long wait the old one earned.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_token_ends_the_wait_even_with_no_local_program_connected() {
    let pki = Pki::new("test CA");
    let srv = FeedServer::start(pki.acceptor(&["localhost"])).await;
    srv.push(Reply::Close(4001, "token revoked"));
    let h = Helper::start(&srv.server_name(), Some(TOKEN), pki.tls());
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"a").await.unwrap();
    let l = h.wait_message(Kind::Beast, "oceania-feeder link").await;
    assert_eq!(l.reason, Some(status::Reason::Rejected));
    // readsb's connection was closed with the WebSocket.
    closed(&mut local, 5).await;
    drop(local);
    let new_token = "adsbfeed_NEWtokenAfterLinkAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let mut c = config::load(&h.path).unwrap();
    c.token = Some(config::Token::parse(new_token).unwrap());
    config::save(&h.path, &c).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut local = h.local(Kind::Beast).await;
    local.write_all(b"b").await.unwrap();
    // fast() makes the wait after a refused token 30 s.
    wait_until(5, "connected with the new token", || srv.st().upgraded >= 2).await;
    h.wait_state(Kind::Beast, State::Connected).await;
    assert_eq!(h.link(Kind::Beast).reason, None);
}
