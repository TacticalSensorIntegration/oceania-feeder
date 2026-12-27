//! Test servers on 127.0.0.1 with a throwaway CA: a TLS WebSocket feed server and a TLS JSON
//! API server, both scripted.
#![allow(dead_code)]

use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use oceania_feeder::{backoff::Timing, config, tls::Tls};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::{
    Bytes, Message,
    handshake::server::{ErrorResponse, Request, Response},
    http::{HeaderValue, StatusCode},
    protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode},
};

pub const TOKEN: &str = "adsbfeed_TESTsecretTOKENvalue0123456789abcdefghijklmno";
pub const UUID: &str = "0b9f3a4e-1c2d-4e5f-8a9b-0c1d2e3f4a5b";

/// Timings short enough for tests.
pub fn fast() -> Timing {
    Timing {
        first: Duration::from_millis(50),
        max: Duration::from_millis(400),
        reset_after: Duration::from_secs(1),
        unauthorized: Duration::from_secs(30),
        awaiting_approval: Duration::from_secs(20),
        awaiting_location: Duration::from_secs(10),
        retry_after_cap: Duration::from_secs(60),
        ping_every: Duration::from_millis(200),
        silence: Duration::from_millis(1500),
        connect_timeout: Duration::from_secs(3),
        config_poll: Duration::from_millis(100),
        stale_local: Duration::from_millis(300),
    }
}

/// A test certificate authority.
pub struct Pki {
    ca: CertifiedIssuer<'static, KeyPair>,
}

impl Pki {
    pub fn new(name: &str) -> Pki {
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        p.distinguished_name.push(DnType::CommonName, name);
        Pki {
            ca: CertifiedIssuer::self_signed(p, KeyPair::generate().unwrap()).unwrap(),
        }
    }

    pub fn ca_pem(&self) -> String {
        self.ca.pem()
    }

    /// The helper's TLS trusting this CA as well as the webpki roots.
    pub fn tls(&self) -> Tls {
        Tls::with_extra_roots(self.ca_pem().as_bytes()).unwrap()
    }

    /// A server certificate for `names`, signed by this CA.
    pub fn acceptor(&self, names: &[&str]) -> TlsAcceptor {
        let key = KeyPair::generate().unwrap();
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let cert = CertificateParams::new(names)
            .unwrap()
            .signed_by(&key, &self.ca)
            .unwrap();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.der().to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .unwrap();
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        TlsAcceptor::from(Arc::new(cfg))
    }
}

/// What the feed server does with the next connection.
#[derive(Clone, Debug)]
pub enum Reply {
    /// Upgrade, record what arrives, send what the test queues.
    Accept,
    /// Answer the upgrade request with this status, headers and body.
    Reject {
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: String,
    },
    /// Upgrade, then close at once with this code and reason.
    Close(u16, &'static str),
    /// Upgrade, then never read or write again.
    Silent,
    /// Upgrade, then never read, but ping the helper every 200 ms.
    PingOnly,
    /// Upgrade, then reset the TCP connection (no close frame).
    Reset,
}

#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub path: String,
    pub authorization: Option<String>,
    pub user_agent: Option<String>,
}

#[derive(Default)]
pub struct FeedState {
    pub replies: VecDeque<Reply>,
    pub tcp_connections: usize,
    pub tls_failures: usize,
    pub requests: Vec<Seen>,
    pub request_times: Vec<Instant>,
    pub upgraded: usize,
    pub received: Vec<u8>,
    pub largest_message: usize,
    pub messages: usize,
    pub texts: usize,
    pub pings: usize,
    pub pongs: usize,
    /// The open connection's queue towards the helper.
    pub current: Option<mpsc::UnboundedSender<Message>>,
}

#[derive(Clone)]
pub struct FeedServer {
    pub addr: SocketAddr,
    pub state: Arc<Mutex<FeedState>>,
}

impl FeedServer {
    pub async fn start(acceptor: TlsAcceptor) -> FeedServer {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let state = Arc::new(Mutex::new(FeedState::default()));
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = l.accept().await else {
                    continue;
                };
                st.lock().unwrap().tcp_connections += 1;
                tokio::spawn(feed_conn(tcp, acceptor.clone(), st.clone()));
            }
        });
        FeedServer { addr, state }
    }

    pub fn push(&self, r: Reply) {
        self.state.lock().unwrap().replies.push_back(r);
    }

    pub fn st(&self) -> std::sync::MutexGuard<'_, FeedState> {
        self.state.lock().unwrap()
    }

    /// Sends a message to the helper on the open connection.
    pub fn send(&self, m: Message) -> bool {
        self.st()
            .current
            .as_ref()
            .is_some_and(|tx| tx.send(m).is_ok())
    }

    pub fn server_name(&self) -> String {
        format!("localhost:{}", self.addr.port())
    }
}

async fn feed_conn(tcp: TcpStream, acceptor: TlsAcceptor, st: Arc<Mutex<FeedState>>) {
    let Ok(tls) = acceptor.accept(tcp).await else {
        st.lock().unwrap().tls_failures += 1;
        return;
    };
    let reply = st
        .lock()
        .unwrap()
        .replies
        .pop_front()
        .unwrap_or(Reply::Accept);
    let st2 = st.clone();
    let r2 = reply.clone();
    let cb = move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        let h = |n: &str| {
            req.headers()
                .get(n)
                .map(|v| v.to_str().unwrap_or("?").to_owned())
        };
        {
            let mut s = st2.lock().unwrap();
            s.requests.push(Seen {
                path: req.uri().path().to_owned(),
                authorization: h("authorization"),
                user_agent: h("user-agent"),
            });
            s.request_times.push(Instant::now());
        }
        match r2 {
            Reply::Reject {
                status,
                headers,
                body,
            } => {
                let mut e = ErrorResponse::new(Some(body));
                *e.status_mut() = StatusCode::from_u16(status).unwrap();
                for (k, v) in headers {
                    e.headers_mut()
                        .insert(k, HeaderValue::from_str(&v).unwrap());
                }
                Err(e)
            }
            _ => Ok(resp),
        }
    };
    let cfg = WebSocketConfig::default();
    let Ok(ws) = tokio_tungstenite::accept_hdr_async_with_config(tls, cb, Some(cfg)).await else {
        return;
    };
    st.lock().unwrap().upgraded += 1;
    let (mut tx, mut rx) = ws.split();
    match reply {
        Reply::Close(code, reason) => {
            let _ = tx
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::from(code),
                    reason: reason.into(),
                })))
                .await;
            // Let the helper's reply arrive.
            let _ = tokio::time::timeout(Duration::from_secs(2), rx.next()).await;
        }
        Reply::PingOnly => loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if tx.send(Message::Ping(Bytes::new())).await.is_err() {
                break;
            }
        },
        Reply::Reset => {
            // Once the connection is up and data flows, reset it.
            let _ = rx.next().await;
            let ws = tx.reunite(rx).unwrap();
            let _ = ws.get_ref().get_ref().0.set_zero_linger();
            drop(ws);
        }
        Reply::Silent => {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            drop((tx, rx));
        }
        _ => {
            let (qtx, mut qrx) = mpsc::unbounded_channel();
            st.lock().unwrap().current = Some(qtx);
            loop {
                tokio::select! {
                    m = rx.next() => match m {
                        Some(Ok(Message::Binary(b))) => {
                            let mut s = st.lock().unwrap();
                            s.largest_message = s.largest_message.max(b.len());
                            s.messages += 1;
                            s.received.extend_from_slice(&b);
                        }
                        Some(Ok(Message::Text(_))) => st.lock().unwrap().texts += 1,
                        Some(Ok(Message::Ping(_))) => st.lock().unwrap().pings += 1,
                        Some(Ok(Message::Pong(_))) => st.lock().unwrap().pongs += 1,
                        Some(Ok(_)) => {}
                        _ => break,
                    },
                    m = qrx.recv() => match m {
                        Some(m) => { if tx.send(m).await.is_err() { break; } }
                        None => break,
                    },
                }
            }
        }
    }
}

/// A recorded API request.
#[derive(Clone, Debug)]
pub struct ApiRequest {
    pub path: String,
    pub body: serde_json::Value,
    pub user_agent: Option<String>,
    pub authorization: Option<String>,
    pub at: Instant,
}

/// Status, extra headers, body.
pub type ApiReply = (u16, Vec<(&'static str, String)>, String);

#[derive(Default)]
pub struct ApiState {
    pub replies: VecDeque<ApiReply>,
    /// Once `replies` is empty: the reply for a path, every time.
    pub repeat: HashMap<String, ApiReply>,
    pub requests: Vec<ApiRequest>,
    pub tls_failures: usize,
    /// New connections get the other certificate (see [`ApiServer::start_with_other`]).
    pub other_tls: bool,
}

#[derive(Clone)]
pub struct ApiServer {
    pub addr: SocketAddr,
    pub state: Arc<Mutex<ApiState>>,
}

impl ApiServer {
    pub async fn start(acceptor: TlsAcceptor) -> ApiServer {
        Self::start_with_other(acceptor.clone(), acceptor).await
    }

    /// Like [`ApiServer::start`]; connections use `other` once `state.other_tls` is set.
    pub async fn start_with_other(acceptor: TlsAcceptor, other: TlsAcceptor) -> ApiServer {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let state = Arc::new(Mutex::new(ApiState::default()));
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = l.accept().await else {
                    continue;
                };
                let a = if st.lock().unwrap().other_tls {
                    other.clone()
                } else {
                    acceptor.clone()
                };
                tokio::spawn(api_conn(tcp, a, st.clone()));
            }
        });
        ApiServer { addr, state }
    }

    pub fn reply(&self, status: u16, body: serde_json::Value) {
        self.reply_with(status, vec![], body);
    }

    pub fn reply_with(
        &self,
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: serde_json::Value,
    ) {
        self.state
            .lock()
            .unwrap()
            .replies
            .push_back((status, headers, body.to_string()));
    }

    /// Answers every request to `path` with this, once the queued replies are used up.
    pub fn repeat(&self, path: &str, status: u16, body: serde_json::Value) {
        self.state
            .lock()
            .unwrap()
            .repeat
            .insert(path.to_owned(), (status, vec![], body.to_string()));
    }

    pub fn requests(&self) -> Vec<ApiRequest> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn server_name(&self) -> String {
        format!("localhost:{}", self.addr.port())
    }
}

async fn api_conn(tcp: TcpStream, acceptor: TlsAcceptor, st: Arc<Mutex<ApiState>>) {
    let Ok(mut s) = acceptor.accept(tcp).await else {
        st.lock().unwrap().tls_failures += 1;
        return;
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let Ok(n) = s.read(&mut chunk).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > 65536 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .unwrap_or("")
        .split(' ')
        .nth(1)
        .unwrap_or("")
        .to_owned();
    let mut len = 0usize;
    let mut ua = None;
    let mut authorization = None;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => len = v.trim().parse().unwrap_or(0),
                "user-agent" => ua = Some(v.trim().to_owned()),
                "authorization" => authorization = Some(v.trim().to_owned()),
                _ => {}
            }
        }
    }
    while buf.len() < head_end + len {
        let Ok(n) = s.read(&mut chunk).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body =
        serde_json::from_slice(&buf[head_end..head_end + len]).unwrap_or(serde_json::Value::Null);
    let (status, headers, reply) = {
        let mut g = st.lock().unwrap();
        g.requests.push(ApiRequest {
            path: path.clone(),
            body,
            user_agent: ua,
            authorization,
            at: Instant::now(),
        });
        g.replies
            .pop_front()
            .or_else(|| g.repeat.get(&path).cloned())
            .unwrap_or((500, vec![], "{\"error\":\"internal error\"}".into()))
    };
    // A slow answer: the request has been taken (and recorded) before the reply arrives.
    if let Some((_, ms)) = headers.iter().find(|(k, _)| *k == "x-delay-ms") {
        tokio::time::sleep(Duration::from_millis(ms.parse().unwrap())).await;
    }
    let mut out = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.len()
    );
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    out.push_str(&reply);
    let _ = s.write_all(out.as_bytes()).await;
    let _ = s.shutdown().await;
}

/// A port free on 127.0.0.1 right now, never handed out twice in this process, and below the
/// kernel's ephemeral range (from 32768 up on Linux), so no listener bound to port 0 by another
/// test can take it before the helper does.
pub fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let _ = NEXT.compare_exchange(
        0,
        20_000 + (std::process::id() % 1000) as u16 * 10,
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
    loop {
        let p = NEXT.fetch_add(1, Ordering::SeqCst);
        assert!(p < 32_000, "ran out of test ports");
        if std::net::TcpListener::bind(("127.0.0.1", p)).is_ok() {
            return p;
        }
    }
}

/// A config file in `dir`, with local ports of its own and no link endpoint or map.
pub fn config_file(dir: &Path, server: &str, token: Option<&str>) -> (PathBuf, config::Config) {
    let c = config::Config {
        server: server.parse().unwrap(),
        token: token.map(|t| config::Token::parse(t).unwrap()),
        uuid: Some(UUID.parse().unwrap()),
        beast_port: free_port(),
        mlat_port: free_port(),
        link_port: None,
        map_port: None,
    };
    let p = dir.join("feeder.toml");
    config::save(&p, &c).unwrap();
    (p, c)
}

/// Polls `f` every 20 ms until it is true or `secs` pass.
pub async fn wait_until(secs: u64, what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
