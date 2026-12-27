//! The feed links: one per kind (Beast, MLAT). Each listens on 127.0.0.1, and while a local
//! program is connected and the feeder is linked, carries its bytes over a TLS WebSocket to
//! `wss://<server>/feed/<kind>`.
//!
//! - One local connection per kind at a time: a newer one replaces the older.
//! - A WebSocket is opened only while a local connection exists. When it ends, the local
//!   connection is dropped too: a local stream is never carried across WebSocket connections,
//!   so the server always sees a stream from its start (a Beast frame boundary, the MLAT
//!   handshake).
//! - While waiting to connect, local bytes are left unread (only the connection's end is
//!   watched for), so a stream reaches the server from its first byte. A Beast connection that
//!   has waited longer than [`Timing::stale_local`] (5 s) with data pending is dropped instead
//!   of connected: its data is old, and readsb reconnects with a fresh stream.
//! - Local bytes go out batched: one message per [`BATCH_WAIT`] at most (or per 16 KiB), as the
//!   server charges 64 bytes per message against its rate limit.
//! - Memory is bounded whatever either side does: one 16 KiB read buffer, at most four queued
//!   messages, incoming messages of at most 64 KiB, and the local side is read only as fast as
//!   the WebSocket takes it.
//! - Nothing ends the process: every network, DNS, TLS or server problem is reported in plain
//!   words and retried with [`Backoff`]; a panic in a link restarts that link.

use std::{
    io,
    net::Ipv4Addr,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::{FutureExt, SinkExt, StreamExt, stream::FuturesUnordered};
use rand::{SeedableRng, rngs::StdRng};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch},
    time::{Instant, interval_at, sleep, sleep_until, timeout},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream,
    tungstenite::{
        self, Bytes, Message,
        client::IntoClientRequest,
        http::{HeaderValue, header},
        protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode},
    },
};

use crate::{
    backoff::{Backoff, Timing, Wait},
    config::{self, Config, ConfigError, Server, Token},
    link_api, log,
    status::{self, Reason, Shared, State},
    tls::Tls,
};

/// Largest read from the local program, and so the largest message sent.
const CHUNK: usize = 16 * 1024;
/// Largest message or frame accepted from the server (its own cap).
const MAX_INCOMING: usize = 64 * 1024;
/// How long a batch of local bytes may wait for more before it is sent.
const BATCH_WAIT: Duration = Duration::from_millis(50);
/// Messages queued towards the server.
const QUEUE: usize = 4;
/// How long queued data may take to go out after the local program closes.
const DRAIN_WAIT: Duration = Duration::from_secs(5);
/// How long our close handshake may take.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Beast,
    Mlat,
}

impl Kind {
    pub fn path(self) -> &'static str {
        match self {
            Kind::Beast => "/feed/beast",
            Kind::Mlat => "/feed/mlat",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Beast => "Beast",
            Kind::Mlat => "MLAT",
        }
    }

    /// The program expected to connect locally.
    pub fn program(self) -> &'static str {
        match self {
            Kind::Beast => "readsb",
            Kind::Mlat => "the MLAT client",
        }
    }

    pub fn port(self, c: &Config) -> u16 {
        match self {
            Kind::Beast => c.beast_port,
            Kind::Mlat => c.mlat_port,
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Kind::Beast => "beast_port",
            Kind::Mlat => "mlat_port",
        }
    }

    /// Old Beast data is worthless; MLAT's handshake must be kept whatever its age.
    fn drop_when_stale(self) -> bool {
        self == Kind::Beast
    }
}

pub struct Options {
    pub config_path: PathBuf,
    /// Where `status.json` is written (the service's own directory).
    pub state_dir: PathBuf,
    pub tls: Tls,
    pub timing: Timing,
    pub status: Shared,
    /// Where the token-free `link.ini` is kept for the Windows feeder service, if anywhere.
    pub link_ini: Option<PathBuf>,
    /// The local link endpoint's settings (it listens only when the config has a `link_port`).
    pub link_api: link_api::Options,
    /// Where the local map's files are (it listens only when the config has a `map_port`).
    pub map: crate::map::Paths,
}

/// The config as last read, and a problem with the file if it couldn't be used (the previous
/// config then stays in force).
#[derive(Clone, PartialEq)]
struct Loaded {
    cfg: Config,
    problem: Option<String>,
}

/// Runs both links and the config and status watchers. Never returns.
pub async fn run(o: Options) {
    // Read before loading: if the file changes in between, the watcher sees a difference and
    // loads it again, rather than missing the change.
    let initial = tokio::fs::read(&o.config_path).await.ok();
    let first = match load_config(&o.config_path) {
        Ok(cfg) => Loaded { cfg, problem: None },
        Err(e) => {
            let words = e.to_string();
            log::problem("config", &words);
            Loaded {
                cfg: Config::default(),
                problem: Some(words),
            }
        }
    };
    o.status.config(&first.cfg, first.problem.clone());
    o.status.local_port(Kind::Beast, first.cfg.beast_port);
    o.status.local_port(Kind::Mlat, first.cfg.mlat_port);
    let (tx, rx) = watch::channel(first);
    log::info(&format!(
        "oceania-feeder {} started; settings {}; status {}.",
        env!("CARGO_PKG_VERSION"),
        o.config_path.display(),
        status::status_path(&o.state_dir).display()
    ));
    // A restarted watcher starts with nothing known, so it loads the file again once: a
    // change may have been missed while it was down.
    let initial = std::sync::Mutex::new(initial);
    // All in this one task, so aborting `run` stops everything (and frees the ports).
    // Each part restarts after a panic; the watch sender lives here, so it outlives them.
    tokio::join!(
        restarting("settings watcher", || watch_config(
            &o.config_path,
            o.timing.config_poll,
            &tx,
            &o.status,
            initial.lock().unwrap_or_else(|e| e.into_inner()).take(),
        )),
        restarting("status writer", || status::write_loop(
            o.status.clone(),
            status::status_path(&o.state_dir)
        )),
        restarting("Beast link", || link_loop(Kind::Beast, &o, rx.clone())),
        restarting("MLAT link", || link_loop(Kind::Mlat, &o, rx.clone())),
        restarting("link endpoint", || link_endpoint(&o, rx.clone())),
        restarting("local map", || map_endpoint(&o, rx.clone())),
        restarting("link.ini writer", || keep_link_ini(&o, rx.clone())),
    );
}

/// Serves the local link endpoint on the config's `link_port`, while it has one; a changed
/// port takes effect at once (a flow waiting on the old one is dropped).
async fn link_endpoint(o: &Options, mut rx: watch::Receiver<Loaded>) {
    loop {
        let port = rx.borrow_and_update().cfg.link_port;
        let moved = port_moved(&mut rx, |c| c.link_port, port);
        match port {
            Some(p) => tokio::select! {
                () = link_api::serve(p, &o.config_path, &o.tls, Some(&o.status), &o.link_api) => {}
                () = moved => {}
            },
            None => moved.await,
        }
    }
}

/// Serves the local map on the config's `map_port`, while it has one; a changed port takes
/// effect at once.
async fn map_endpoint(o: &Options, mut rx: watch::Receiver<Loaded>) {
    loop {
        let port = rx.borrow_and_update().cfg.map_port;
        let moved = port_moved(&mut rx, |c| c.map_port, port);
        match port {
            Some(p) => tokio::select! {
                () = crate::map::serve(p, &o.map, &o.config_path, &o.tls) => {}
                () = moved => {}
            },
            None => moved.await,
        }
    }
}

/// Returns once the config's port (as `port_of` reads it) is no longer `port`.
async fn port_moved(
    rx: &mut watch::Receiver<Loaded>,
    port_of: fn(&Config) -> Option<u16>,
    port: Option<u16>,
) {
    while port_of(&rx.borrow().cfg) == port {
        changed(rx).await;
    }
}

/// Keeps `link.ini` (Windows: read by the feeder service; no token in it) in step with the config.
async fn keep_link_ini(o: &Options, mut rx: watch::Receiver<Loaded>) {
    let Some(path) = &o.link_ini else {
        return std::future::pending().await;
    };
    let mut written = std::fs::read_to_string(path).ok();
    loop {
        let text = link_api::link_ini(&rx.borrow_and_update().cfg);
        if written.as_deref() != Some(&text) {
            match link_api::write_link_ini(path, &text) {
                Ok(()) => {
                    log::info(&format!(
                        "Wrote {} ({}).",
                        path.display(),
                        if text.starts_with("linked=1") {
                            "linked"
                        } else {
                            "not linked"
                        }
                    ));
                    written = Some(text);
                }
                Err(e) => {
                    log::problem(
                        "link-ini",
                        &format!(
                            "Can't write {}: {}. The feeder programs read it to know whether to feed through oceania-feeder.",
                            path.display(),
                            log::redact(&e.to_string())
                        ),
                    );
                    tokio::select! {
                        () = sleep(Duration::from_secs(5)) => {}
                        () = changed(&mut rx) => {}
                    }
                    continue;
                }
            }
        }
        changed(&mut rx).await;
    }
}

/// Runs what `make` builds, forever: after a panic (which must never happen, but must not stop
/// the feed for months either) it is logged and started again 5 seconds later.
async fn restarting<F, Fut>(what: &str, mut make: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    loop {
        let _ = AssertUnwindSafe(make()).catch_unwind().await;
        log::problem(
            &format!("{what}:restart"),
            &format!("Internal error in the {what}; restarting it in 5 seconds."),
        );
        sleep(Duration::from_secs(5)).await;
    }
}

/// Waits for a config change. Should the sender ever be gone, waits forever rather than
/// reporting a change at once (which would spin).
async fn changed(rx: &mut watch::Receiver<Loaded>) {
    if rx.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Loads the config, logging any settings this version ignores.
fn load_config(path: &Path) -> Result<Config, ConfigError> {
    match config::load_with_warnings(path) {
        Ok((c, warnings)) => {
            for w in warnings {
                log::problem(&format!("config-warning:{}", warning_key(&w)), &w);
            }
            Ok(c)
        }
        Err(ConfigError::Missing(_)) => Ok(Config::default()),
        Err(e) => Err(e),
    }
}

/// The setting a warning is about (between the first pair of backticks), so each unknown
/// setting is rate-limited on its own.
fn warning_key(w: &str) -> &str {
    w.split('`').nth(1).unwrap_or(w)
}

/// Re-reads the config file whenever its bytes change (`link` rewrites it).
async fn watch_config(
    path: &Path,
    every: Duration,
    tx: &watch::Sender<Loaded>,
    st: &Shared,
    mut last: Option<Vec<u8>>,
) {
    loop {
        sleep(every).await;
        let now = tokio::fs::read(path).await.ok();
        if now == last {
            continue;
        }
        last = now;
        let previous = tx.borrow().cfg.clone();
        let next = match load_config(path) {
            Ok(cfg) => {
                log::info(&format!(
                    "Settings file {} changed; using it.",
                    path.display()
                ));
                Loaded { cfg, problem: None }
            }
            Err(e) => {
                let words = match &e {
                    ConfigError::Missing(_) => e.to_string(),
                    _ => format!("{e} Still using the settings read before."),
                };
                log::problem("config", &words);
                Loaded {
                    cfg: if matches!(e, ConfigError::Missing(_)) {
                        Config::default()
                    } else {
                        previous
                    },
                    problem: Some(words),
                }
            }
        };
        st.config(&next.cfg, next.problem.clone());
        tx.send_if_modified(|cur| {
            let changed = *cur != next;
            *cur = next;
            changed
        });
    }
}

/// Listens on `127.0.0.1:<port>` only.
pub async fn bind_local(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await
}

async fn bind_with_retry(kind: Kind, port: u16, o: &Options) -> TcpListener {
    let mut backoff = Backoff::new(o.timing);
    let mut rng = StdRng::from_os_rng();
    loop {
        match bind_local(port).await {
            Ok(l) => return l,
            Err(e) => {
                let words = if e.kind() == io::ErrorKind::AddrInUse {
                    format!(
                        "Port 127.0.0.1:{port} is already in use by another program, so {program}'s data can't be received. \
                         Look for another copy of oceania-feeder, or another program set to use this port: \
                         on Linux run `sudo ss -ltnp 'sport = :{port}'`, on Windows `netstat -abno | findstr :{port}` as administrator. \
                         Or choose another port with {setting} in the settings file.",
                        program = kind.program(),
                        setting = kind.setting(),
                    )
                } else {
                    format!(
                        "Can't listen on 127.0.0.1:{port} for {program}: {why}.",
                        program = kind.program(),
                        why = log::redact(&e.to_string())
                    )
                };
                let d = backoff.next(Wait::Normal, std::time::Instant::now(), &mut rng);
                o.status.set(
                    kind,
                    State::PortBusy,
                    &format!("{words} Trying again {}.", status::in_words(d)),
                );
                log::problem(
                    &format!("{kind:?}:bind"),
                    &format!("{}: {words}", kind.name()),
                );
                sleep(d).await;
            }
        }
    }
}

/// Waits for a local connection (errors such as running out of file handles are waited out).
async fn accept(kind: Kind, l: &TcpListener) -> TcpStream {
    loop {
        match l.accept().await {
            Ok((s, _)) => {
                let _ = s.set_nodelay(true);
                return s;
            }
            Err(e) => {
                log::problem(
                    &format!("{kind:?}:accept"),
                    &format!(
                        "{}: couldn't accept a local connection: {}.",
                        kind.name(),
                        log::redact(&e.to_string())
                    ),
                );
                sleep(Duration::from_millis(500)).await;
            }
        }
    }
}

struct Local {
    stream: TcpStream,
    since: Instant,
}

impl Local {
    fn new(stream: TcpStream) -> Local {
        Local {
            stream,
            since: Instant::now(),
        }
    }

    /// Waited long with data pending: the data is old.
    fn stale(&self, kind: Kind, limit: Duration) -> bool {
        let mut b = [0u8; 1];
        kind.drop_when_stale()
            && self.since.elapsed() > limit
            && matches!(self.stream.peek(&mut b).now_or_never(), Some(Ok(n)) if n > 0)
    }
}

/// Returns when the local program has gone, leaving its bytes unread.
async fn local_gone(s: &TcpStream) {
    let mut b = [0u8; 1];
    loop {
        match s.peek(&mut b).await {
            Ok(0) | Err(_) => return,
            // Data waits for the WebSocket; look again later.
            Ok(_) => sleep(Duration::from_millis(500)).await,
        }
    }
}

/// A problem in plain words, and the wait it calls for.
pub(crate) struct Problem {
    pub(crate) words: String,
    pub(crate) wait: Wait,
}

impl Problem {
    fn new(words: impl Into<String>, wait: Wait) -> Problem {
        Problem {
            words: words.into(),
            wait,
        }
    }
}

async fn link_loop(kind: Kind, o: &Options, mut cfg_rx: watch::Receiver<Loaded>) {
    let st = &o.status;
    let port = kind.port(&cfg_rx.borrow().cfg);
    st.local_port(kind, port);
    let listener = bind_with_retry(kind, port, o).await;
    let mut backoff = Backoff::new(o.timing);
    let mut rng = StdRng::from_os_rng();
    let mut next_at = Instant::now();
    // The problem behind the current wait, shown again while it lasts.
    let mut pending: Option<(String, Option<Reason>)> = None;
    let mut local: Option<Local> = None;
    let mut port_warned = false;
    // The sign-in and server of the last pass: a wait for an old token's problem ends with it.
    let mut signed_in: Option<(Option<Token>, Server)> = None;
    loop {
        let loaded = cfg_rx.borrow_and_update().clone();
        let now = (loaded.cfg.token.clone(), loaded.cfg.server.clone());
        if signed_in.as_ref().is_some_and(|was| *was != now) {
            // New settings (after linking): try them at once, whatever was being waited for.
            next_at = Instant::now();
            backoff = Backoff::new(o.timing);
            pending = None;
        }
        signed_in = Some(now);
        if kind.port(&loaded.cfg) != port && !port_warned {
            port_warned = true;
            log::info(&format!(
                "{}: {} changed in the settings; it takes effect when oceania-feeder restarts.",
                kind.name(),
                kind.setting()
            ));
        }
        let server = loaded.cfg.server.clone();

        let Some(l) = local.as_ref() else {
            match &pending {
                Some((p, why)) if Instant::now() < next_at => {
                    st.waiting_because(kind, p, next_at - Instant::now(), *why);
                }
                _ => st.set(
                    kind,
                    State::WaitingForLocal,
                    &format!(
                        "Waiting for {} to connect to 127.0.0.1:{port} (nothing to send yet).",
                        kind.program()
                    ),
                ),
            }
            tokio::select! {
                s = accept(kind, &listener) => local = Some(Local::new(s)),
                () = sleep_until(next_at), if pending.is_some() && Instant::now() < next_at => {}
                () = changed(&mut cfg_rx) => {}
            }
            continue;
        };

        let Some(token) = loaded.cfg.token.clone() else {
            let words = match &loaded.problem {
                Some(p) => p.clone(),
                None => "Not linked to an account yet. Run `oceania-feeder link` to sign in or create an account.".into(),
            };
            st.set(kind, State::NotLinked, &words);
            tokio::select! {
                () = changed(&mut cfg_rx) => {}
                s = accept(kind, &listener) => local = Some(Local::new(s)),
                () = local_gone(&l.stream) => local = None,
            }
            continue;
        };

        if Instant::now() < next_at {
            if let Some((p, why)) = &pending {
                st.waiting_because(kind, p, next_at - Instant::now(), *why);
            }
            tokio::select! {
                () = sleep_until(next_at) => {}
                () = changed(&mut cfg_rx) => {}
                s = accept(kind, &listener) => local = Some(Local::new(s)),
                () = local_gone(&l.stream) => local = None,
            }
            continue;
        }

        if l.stale(kind, o.timing.stale_local) {
            log::info(&format!(
                "{}: dropping a local connection whose data waited too long; {} will reconnect.",
                kind.name(),
                kind.program()
            ));
            local = None;
            continue;
        }

        st.connecting(
            kind,
            &format!("Connecting to {server}."),
            pending.as_ref().and_then(|(_, why)| *why),
        );
        let attempt = tokio::select! {
            r = connect(kind, &server, &token, o) => Some(r),
            s = accept(kind, &listener) => { local = Some(Local::new(s)); None }
            () = local_gone(&l.stream) => { local = None; None }
        };
        let Some(attempt) = attempt else { continue };
        let now = Instant::now();
        let ws = match attempt {
            Ok(ws) => ws,
            Err(p) => {
                let d = backoff.next(p.wait, now.into_std(), &mut rng);
                next_at = now + d;
                let why = reason_of(&p.words, p.wait);
                st.waiting_because(kind, &p.words, d, why);
                log::problem(
                    &format!("{kind:?}:{}", p.words),
                    &format!(
                        "{}: {} Trying again {}.",
                        kind.name(),
                        p.words,
                        status::in_words(d)
                    ),
                );
                pending = Some((p.words, why));
                continue;
            }
        };

        pending = None;
        backoff.connected(now.into_std());
        st.set(kind, State::Connected, &format!("Connected to {server}."));
        log::info(&format!("{}: connected to {server}.", kind.name()));
        let Some(l) = local.take() else { continue };
        let end = pump(
            kind,
            ws,
            l.stream,
            &listener,
            &mut cfg_rx,
            &token,
            &server,
            o,
        )
        .await;
        st.reconnected(kind);
        let now = Instant::now();
        let (problem, wait, info) = describe_end(kind, &end, o.timing, &server);
        if let End::Replaced(s) = end {
            local = Some(Local::new(s));
        }
        let d = backoff.next(wait, now.into_std(), &mut rng);
        next_at = now + d;
        match problem {
            Some(p) => {
                let why = reason_of(&p, wait);
                st.waiting_because(kind, &p, d, why);
                log::problem(
                    &format!("{kind:?}:{p}"),
                    &format!("{}: {p} Trying again {}.", kind.name(), status::in_words(d)),
                );
                pending = Some((p, why));
            }
            None => {
                log::info(&format!("{}: {info}", kind.name()));
                st.reconnecting(kind, &info, d);
            }
        }
    }
}

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(CHUNK)
        .write_buffer_size(0)
        .max_write_buffer_size(4 * MAX_INCOMING)
        .max_message_size(Some(MAX_INCOMING))
        .max_frame_size(Some(MAX_INCOMING))
}

/// How long one address is tried before the next is tried beside it.
const NEXT_ADDRESS: Duration = Duration::from_millis(300);

/// Connects to whichever of `addresses` answers first: IPv6 and IPv4 in turn, each started
/// `after` the one before it, or as soon as that fails. So an IPv6 (or IPv4) that swallows
/// everything never keeps a working other one waiting.
async fn connect_any(
    addresses: Vec<std::net::SocketAddr>,
    after: Duration,
) -> io::Result<TcpStream> {
    let (v6, v4): (Vec<_>, Vec<_>) = addresses.into_iter().partition(|a| a.is_ipv6());
    let (mut v6, mut v4) = (v6.into_iter(), v4.into_iter());
    let mut next = std::iter::from_fn(move || {
        let a = v6.next().or_else(|| v4.next());
        std::mem::swap(&mut v6, &mut v4);
        a
    });
    let mut tries = FuturesUnordered::new();
    let mut problem = io::Error::new(io::ErrorKind::NotFound, "no address");
    let mut left = true;
    loop {
        if left {
            match next.next() {
                Some(a) => tries.push(TcpStream::connect(a)),
                None => left = false,
            }
        }
        if tries.is_empty() {
            if left {
                continue;
            }
            return Err(problem);
        }
        tokio::select! {
            r = tries.next() => match r {
                Some(Ok(s)) => return Ok(s),
                Some(Err(e)) => problem = e,
                None => {}
            },
            () = sleep(after), if left => {}
        }
    }
}

/// Opens the WebSocket: DNS, TCP, verified TLS, then the upgrade carrying the token.
async fn connect(kind: Kind, server: &Server, token: &Token, o: &Options) -> Result<Ws, Problem> {
    // Always wss: the token never goes over plain TCP.
    let url = format!("wss://{server}{}", kind.path());
    let mut req = url.into_client_request().map_err(|_| {
        Problem::new(
            format!("The server address {server} is not usable."),
            Wait::Normal,
        )
    })?;
    let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
        .map_err(|_| Problem::new(BAD_TOKEN, Wait::Unauthorized))?;
    auth.set_sensitive(true);
    req.headers_mut().insert(header::AUTHORIZATION, auth);
    req.headers_mut().insert(
        header::USER_AGENT,
        HeaderValue::from_static(crate::USER_AGENT),
    );
    let fut = async {
        let addresses = tokio::net::lookup_host((server.host(), server.port())).await?;
        let tcp = connect_any(addresses.collect(), NEXT_ADDRESS).await?;
        let _ = tcp.set_nodelay(true);
        tokio_tungstenite::client_async_tls_with_config(
            req,
            tcp,
            Some(ws_config()),
            Some(Connector::Rustls(o.tls.client_config())),
        )
        .await
    };
    match timeout(o.timing.connect_timeout, fut).await {
        Err(_) => Err(Problem::new(
            format!(
                "No answer from {server} within {}. The internet connection may be down or very slow.",
                status::span(o.timing.connect_timeout.as_secs().max(1))
            ),
            Wait::Normal,
        )),
        Ok(Err(e)) => Err(classify(&e, server, kind)),
        Ok(Ok((ws, _))) => Ok(ws),
    }
}

pub(crate) const CLOUDFLARE_BLOCK: &str = "Blocked by a country or network rule (Cloudflare answered 403 Forbidden). Connections from this network or country aren't allowed; this is not a problem with the sign-in.";

const BAD_TOKEN: &str = "The server doesn't accept this feeder's sign-in (its token was revoked or replaced, or the feeder was removed or disabled). Sign in again: run `oceania-feeder link`.";

/// What the tray's page tells apart among the problems: a refused token, and MLAT waiting for
/// the location or for approval.
fn reason_of(words: &str, wait: Wait) -> Option<Reason> {
    match wait {
        // 1008 waits as long, but is not about the token.
        Wait::Unauthorized if words == BAD_TOKEN => Some(Reason::Rejected),
        Wait::AwaitingLocation => Some(Reason::WaitingLocation),
        Wait::AwaitingApproval => Some(Reason::WaitingApproval),
        _ => None,
    }
}

fn retry_after(r: &tungstenite::handshake::client::Response) -> Wait {
    r.headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(Wait::Normal, |s| Wait::RetryAfter(Duration::from_secs(s)))
}

/// A failed connection attempt in plain words. Never quotes the server's body.
fn classify(e: &tungstenite::Error, server: &Server, kind: Kind) -> Problem {
    use tungstenite::Error as E;
    match e {
        E::Http(r) => {
            let code = r.status().as_u16();
            let wait = retry_after(r);
            match code {
                401 => Problem::new(BAD_TOKEN, Wait::Unauthorized),
                403 if looks_like_cloudflare(r) => Problem::new(CLOUDFLARE_BLOCK, Wait::Normal),
                403 => Problem::new(
                    "The server refused the connection (403 Forbidden). This is not a problem with the sign-in.",
                    Wait::Normal,
                ),
                404 if kind == Kind::Mlat => Problem::new(
                    "The server doesn't accept MLAT yet; Beast is unaffected.",
                    Wait::Normal,
                ),
                404 => Problem::new(
                    format!(
                        "The server at {server} doesn't offer feeding (404 Not Found). Check `server` in the settings file; it is normally {}.",
                        config::DEFAULT_SERVER
                    ),
                    Wait::Normal,
                ),
                429 => Problem::new(
                    "The server has had too many attempts from this address (429) and asked to wait.",
                    wait,
                ),
                503 => Problem::new("The server is busy (503) and asked to wait.", wait),
                400 => Problem::new(
                    "The server's gateway rejected the connection (400). This is a problem on the server side; nothing needs fixing here.",
                    wait,
                ),
                500..=599 => Problem::new(
                    format!(
                        "The server can't be reached behind its gateway right now (HTTP {code}). This is a problem on the server side; nothing needs fixing here."
                    ),
                    wait,
                ),
                _ => Problem::new(
                    format!("Unexpected answer from the server (HTTP {code})."),
                    wait,
                ),
            }
        }
        E::Io(io) => classify_io(io, server, true),
        E::Tls(t) => Problem::new(
            format!(
                "The secure connection to {server} failed: {}.",
                log::redact(&t.to_string())
            ),
            Wait::Normal,
        ),
        E::Url(_) => Problem::new(
            format!(
                "The server address {server} is not usable. Check `server` in the settings file."
            ),
            Wait::Normal,
        ),
        E::Capacity(_) | E::Protocol(_) | E::HttpFormat(_) | E::Utf8(_) | E::AttackAttempt => {
            Problem::new(
                format!(
                    "{server} didn't answer like a feed server ({}). Check `server` in the settings file, or something on this network may be interfering.",
                    log::redact(&e.to_string())
                ),
                Wait::Normal,
            )
        }
        _ => Problem::new(
            format!(
                "The {} connection failed: {}.",
                kind.name(),
                log::redact(&e.to_string())
            ),
            Wait::Normal,
        ),
    }
}

fn looks_like_cloudflare(r: &tungstenite::handshake::client::Response) -> bool {
    is_cloudflare(r.headers(), r.body().as_deref().unwrap_or_default())
}

/// A Cloudflare answer (its block pages carry `cf-ray` and `Server: cloudflare`).
pub(crate) fn is_cloudflare(h: &tungstenite::http::HeaderMap, body: &[u8]) -> bool {
    h.contains_key("cf-ray")
        || h.get(header::SERVER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("cloudflare"))
        || String::from_utf8_lossy(body)
            .to_ascii_lowercase()
            .contains("cloudflare")
}

/// A network error in plain words; `setup` says whether the connection was still being made.
pub(crate) fn classify_io(e: &io::Error, server: &Server, setup: bool) -> Problem {
    if let Some(tls) = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
        return classify_tls(tls, server);
    }
    let host = server.host();
    let text = e.to_string().to_ascii_lowercase();
    let words = match e.kind() {
        io::ErrorKind::ConnectionRefused => format!(
            "{server} refused the connection. The server may be down; this is retried by itself."
        ),
        io::ErrorKind::TimedOut => {
            format!("No answer from {server}. The internet connection may be down.")
        }
        io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::NetworkDown => {
            "There is no route to the internet. Check that this computer is connected.".into()
        }
        io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::BrokenPipe => {
            if setup {
                format!(
                    "The connection to {server} was cut off while it was being set up. Something on this network may be blocking it."
                )
            } else {
                format!("The connection to {server} was cut off.")
            }
        }
        _ if text.contains("lookup")
            || text.contains("resolve")
            || text.contains("name or service")
            || text.contains("no such host")
            || text.contains("nodename") =>
        {
            format!(
                "Can't find {host} (the DNS lookup failed). Check this computer's internet connection and DNS settings."
            )
        }
        _ => format!(
            "Couldn't connect to {server}: {}.",
            log::redact(&e.to_string())
        ),
    };
    Problem::new(words, Wait::Normal)
}

pub(crate) fn classify_tls(e: &rustls::Error, server: &Server) -> Problem {
    use rustls::CertificateError as C;
    let host = server.host();
    let stopped = "The connection was stopped before anything was sent.";
    let words = match e {
        rustls::Error::InvalidCertificate(c) => match c {
            C::NotValidForName | C::NotValidForNameContext { .. } => format!(
                "Couldn't verify the server's identity: its certificate is for a different name than {host}. {stopped} \
                 Something on this network may be redirecting secure connections."
            ),
            C::Expired
            | C::ExpiredContext { .. }
            | C::NotValidYet
            | C::NotValidYetContext { .. } => format!(
                "Couldn't verify the server's identity: its certificate looks expired or not yet valid, which usually means this computer's clock is wrong. {stopped} \
                 Check the date and time (on Linux: `timedatectl`)."
            ),
            _ => format!(
                "Couldn't verify the server's identity: its certificate isn't from a trusted authority. {stopped} \
                 Something on this network (a company proxy, antivirus, or a Wi-Fi sign-in page) may be intercepting secure connections."
            ),
        },
        other => format!(
            "The secure connection to {server} failed ({}). {stopped}",
            log::redact(&other.to_string())
        ),
    };
    Problem::new(words, Wait::Normal)
}

enum Batch {
    /// Bytes read; the local side is still open.
    Data(usize),
    /// The local side ended (after these bytes, possibly none).
    Last(usize),
}

/// Reads one batch into `buf`: waits for the first bytes, then takes what else arrives within
/// [`BATCH_WAIT`], until `buf` is full. Reads are cancel-safe, so the timeout loses nothing.
async fn read_batch<R: AsyncReadExt + Unpin>(r: &mut R, buf: &mut [u8]) -> Batch {
    let mut len = match r.read(buf).await {
        Ok(0) | Err(_) => return Batch::Last(0),
        Ok(n) => n,
    };
    let deadline = Instant::now() + BATCH_WAIT;
    while len < buf.len() {
        match tokio::time::timeout_at(deadline, r.read(&mut buf[len..])).await {
            Err(_) => break,
            Ok(Ok(0)) | Ok(Err(_)) => return Batch::Last(len),
            Ok(Ok(n)) => len += n,
        }
    }
    Batch::Data(len)
}

/// Why a connection ended.
enum End {
    /// The local program closed its connection.
    LocalClosed,
    /// A newer local connection took over.
    Replaced(TcpStream),
    /// The token or server in the settings changed.
    Reconfigured,
    /// The server closed the WebSocket.
    Closed(Option<CloseFrame>),
    /// Nothing heard from the server for [`Timing::silence`].
    Silent,
    /// The connection broke (plain words).
    Broken(String),
    /// A send to the server made no progress for the silence limit.
    ServerStalled,
    /// A write to the local program made no progress for the silence limit.
    LocalStalled,
}

/// A broken connection in plain words: network causes as [`classify_io`] words them.
fn broken_words(e: &tungstenite::Error, server: &Server) -> String {
    use tungstenite::Error as E;
    match e {
        E::Io(io) => classify_io(io, server, false).words,
        E::Protocol(tungstenite::error::ProtocolError::ResetWithoutClosingHandshake) => {
            format!("The connection to {server} was cut off.")
        }
        E::Capacity(_) => "The server sent a message larger than allowed.".into(),
        other => format!(
            "The connection to {server} failed ({}).",
            log::redact(&other.to_string())
        ),
    }
}

#[allow(clippy::too_many_arguments)]
async fn pump(
    kind: Kind,
    ws: Ws,
    local: TcpStream,
    listener: &TcpListener,
    cfg_rx: &mut watch::Receiver<Loaded>,
    token: &Token,
    server: &Server,
    o: &Options,
) -> End {
    let st = &o.status;
    let t = o.timing;
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (mut lr, mut lw) = local.into_split();
    // `None` asks the writer to finish: everything queued before it has been sent.
    let (tx, mut rx) = mpsc::channel::<Option<Message>>(QUEUE);
    let end = {
        let up = async {
            let mut buf = vec![0u8; CHUNK];
            loop {
                // One message per batch: what arrives within BATCH_WAIT of the first byte, up to
                // CHUNK. The server charges 64 bytes per message, and a busy receiver sends
                // thousands of small frames a second.
                let (len, eof) = match read_batch(&mut lr, &mut buf).await {
                    Batch::Data(len) => (len, false),
                    Batch::Last(len) => (len, true),
                };
                if len > 0 {
                    st.bytes(kind, 0, len as u64);
                    if tx
                        .send(Some(Message::Binary(Bytes::copy_from_slice(&buf[..len]))))
                        .await
                        .is_err()
                    {
                        return End::Broken("internal queue closed".into());
                    }
                }
                if eof {
                    // Let the writer send what is queued, then close; never wait long for it.
                    let deadline = Instant::now() + DRAIN_WAIT;
                    let _ = tokio::time::timeout_at(deadline, tx.send(None)).await;
                    sleep_until(deadline).await;
                    return End::LocalClosed;
                }
            }
        };
        let ping = async {
            let mut iv = interval_at(Instant::now() + t.ping_every, t.ping_every);
            loop {
                iv.tick().await;
                // When the queue is full, data is flowing anyway.
                let _ = tx.try_send(Some(Message::Ping(Bytes::new())));
            }
        };
        let write = async {
            while let Some(m) = rx.recv().await {
                let Some(m) = m else {
                    return End::LocalClosed;
                };
                // A send that makes no progress for the silence limit: the server stopped
                // taking data (or the connection is dead without a reset).
                match timeout(t.silence, ws_tx.send(m)).await {
                    Err(_) => return End::ServerStalled,
                    Ok(Err(e)) => return End::Broken(broken_words(&e, server)),
                    Ok(Ok(())) => {}
                }
            }
            End::Broken("internal queue closed".into())
        };
        let down = async {
            loop {
                match timeout(t.silence, ws_rx.next()).await {
                    Err(_) => return End::Silent,
                    Ok(None) => {
                        return End::Broken(format!(
                            "{server} closed the connection without a goodbye."
                        ));
                    }
                    Ok(Some(Err(e))) => return End::Broken(broken_words(&e, server)),
                    Ok(Some(Ok(m))) => match m {
                        Message::Binary(b) => {
                            match timeout(t.silence, lw.write_all(&b)).await {
                                Err(_) => return End::LocalStalled,
                                Ok(Err(_)) => return End::LocalClosed,
                                Ok(Ok(())) => {}
                            }
                            st.bytes(kind, b.len() as u64, 0);
                        }
                        Message::Close(f) => return End::Closed(f),
                        // Pings are answered by the WebSocket itself; the server never sends text.
                        _ => {}
                    },
                }
            }
        };
        let reconfigured = async {
            loop {
                changed(cfg_rx).await;
                let changed = {
                    let c = &cfg_rx.borrow().cfg;
                    c.token.as_ref() != Some(token) || c.server != *server
                };
                if changed {
                    return End::Reconfigured;
                }
            }
        };
        tokio::select! {
            e = up => e,
            e = write => e,
            e = down => e,
            e = reconfigured => e,
            () = ping => unreachable!("the ping loop never ends"),
            s = accept(kind, listener) => End::Replaced(s),
        }
    };
    // Say goodbye where the connection still works; never wait long.
    match &end {
        End::Silent | End::Broken(_) | End::ServerStalled => {}
        End::Closed(_) => {
            let _ = timeout(CLOSE_WAIT, ws_tx.close()).await;
        }
        _ => {
            let frame = CloseFrame {
                code: CloseCode::Normal,
                reason: "local connection ended".into(),
            };
            let _ = timeout(CLOSE_WAIT, ws_tx.send(Message::Close(Some(frame)))).await;
        }
    }
    end
}

/// A close reason from the server as shown to the user: no control or format characters, at most
/// 120 characters, redacted.
fn close_reason(r: &str) -> String {
    log::shown(r, 120)
}

/// The problem (if it is one), the wait, and a plain line for the log otherwise.
fn describe_end(
    kind: Kind,
    end: &End,
    t: Timing,
    server: &Server,
) -> (Option<String>, Wait, String) {
    let program = kind.program();
    match end {
        End::LocalClosed => (
            None,
            Wait::Normal,
            format!("{program} closed its connection; the server connection was closed too."),
        ),
        End::Replaced(_) => (
            None,
            Wait::Normal,
            format!("{program} connected again; starting a fresh server connection for it."),
        ),
        End::Reconfigured => (
            None,
            Wait::AtOnce,
            "The sign-in or server in the settings changed; reconnecting with the new settings."
                .into(),
        ),
        End::Silent => (
            Some(format!(
                "The server stopped answering (nothing heard for {}). The internet connection may have dropped.",
                status::span(t.silence.as_secs().max(1))
            )),
            Wait::Normal,
            String::new(),
        ),
        End::Broken(why) => (Some(why.clone()), Wait::Normal, String::new()),
        End::ServerStalled => (
            Some(format!(
                "The server stopped taking data for {}. The internet connection may be too slow or have dropped.",
                status::span(t.silence.as_secs().max(1))
            )),
            Wait::Normal,
            String::new(),
        ),
        End::LocalStalled => (
            Some(format!(
                "{program} stopped reading what the server sends for {}; its connection was closed. It reconnects by itself.",
                status::span(t.silence.as_secs().max(1))
            )),
            Wait::Normal,
            String::new(),
        ),
        End::Closed(f) => {
            let code = f.as_ref().map(|f| u16::from(f.code));
            let p = |s: String, w: Wait| (Some(s), w, String::new());
            match code {
                Some(4000) => p(
                    "Another copy of this feeder connected with the same settings and took over. Make sure only one computer uses this feeder's settings file."
                        .into(),
                    Wait::Normal,
                ),
                Some(4001) => p(BAD_TOKEN.into(), Wait::Unauthorized),
                // The server wants a fresh connection (the feeder's approval changed, or its
                // location was saved): its reason says which.
                Some(4002) => {
                    let reason = f
                        .as_ref()
                        .map(|f| close_reason(&f.reason))
                        .filter(|r| !r.is_empty())
                        .map_or(String::new(), |r| format!(" ({r})"));
                    (
                        None,
                        Wait::AtOnce,
                        format!("The server asked to reconnect{reason}; reconnecting at once."),
                    )
                }
                Some(4003) => p(
                    "This feeder is waiting for approval by the network's administrators. MLAT starts once it is approved."
                        .into(),
                    Wait::AwaitingApproval,
                ),
                Some(4004) => p(
                    format!("The server closed the connection because nothing arrived for a while. Check that {program} is sending data."),
                    Wait::Normal,
                ),
                Some(4005) => p(
                    "The connection was too slow for the server; reconnecting.".into(),
                    Wait::Normal,
                ),
                // The owner hasn't set this feeder's location on the website yet (MLAT needs
                // it; the server fills it in). Tried again every two minutes, so MLAT starts soon
                // after a first location is saved.
                Some(4006) => p(
                    format!(
                        "MLAT is waiting for this feeder's location: set it at https://my.{} (your feeder → Set location).",
                        crate::link::link_domain(server)
                    ),
                    Wait::AwaitingLocation,
                ),
                // A policy refusal: for MLAT, the bridge refused the client's handshake
                // (malformed, or another feeder's UUID). Retrying soon would only repeat it.
                Some(1008) => {
                    let reason = f
                        .as_ref()
                        .map(|f| close_reason(&f.reason))
                        .filter(|r| !r.is_empty());
                    let words = match (kind, reason) {
                        (Kind::Mlat, r) => {
                            let r = r.map_or(String::new(), |r| format!(" (\"{r}\")"));
                            format!(
                                "The server refused what {program} sent when it started{r}. Check {program}'s settings (its UUID, user name and location), then restart it."
                            )
                        }
                        (Kind::Beast, Some(r)) => format!(
                            "The server refused the connection: {}.",
                            r.trim_end_matches('.')
                        ),
                        (Kind::Beast, None) => {
                            "The server refused the connection (code 1008).".to_owned()
                        }
                    };
                    p(words, Wait::Unauthorized)
                }
                Some(1013) => p(
                    "The server's receiver isn't available right now. This is a problem on the server side; nothing needs fixing here."
                        .into(),
                    Wait::Normal,
                ),
                Some(1001) => p("The server is restarting.".into(), Wait::Normal),
                Some(1002) => p(
                    format!("The server couldn't read the data (malformed). Check that {program} sends the right format to this port."),
                    Wait::Normal,
                ),
                Some(1003) | Some(1009) => p(
                    format!(
                        "The server refused the data (code {}). This is a fault in oceania-feeder; please report it.",
                        code.unwrap_or(0)
                    ),
                    Wait::Normal,
                ),
                Some(c) => p(format!("The server closed the connection (code {c})."), Wait::Normal),
                None => p("The server closed the connection.".into(), Wait::Normal),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    fn closed(code: u16, reason: &str) -> End {
        End::Closed(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: reason.into(),
        }))
    }

    /// 4002 is sent when the feeder's approval changes and when its location is saved: the
    /// words are the server's reason (cleaned), not a guess, and it reconnects at once.
    #[test]
    fn a_4002_shows_the_servers_reason_and_reconnects_at_once() {
        let server: Server = "feed.example.net".parse().unwrap();
        for kind in [Kind::Beast, Kind::Mlat] {
            let (problem, wait, info) = describe_end(
                kind,
                &closed(4002, "location changed, reconnect\u{7}"),
                Timing::REAL,
                &server,
            );
            assert_eq!(problem, None, "not a problem");
            assert_eq!(wait, Wait::AtOnce);
            assert_eq!(
                info,
                "The server asked to reconnect (location changed, reconnect); reconnecting at once."
            );
        }
        let (_, wait, info) = describe_end(Kind::Beast, &closed(4002, ""), Timing::REAL, &server);
        assert_eq!(wait, Wait::AtOnce);
        assert_eq!(info, "The server asked to reconnect; reconnecting at once.");
    }

    #[test]
    fn a_4006_names_the_website_on_the_servers_parent_domain_and_waits_for_the_location() {
        let server: Server = "feed.oceania.watch".parse().unwrap();
        let (problem, wait, _) = describe_end(
            Kind::Mlat,
            &closed(4006, "set this feeder's location on the website"),
            Timing::REAL,
            &server,
        );
        assert_eq!(
            problem.as_deref(),
            Some(
                "MLAT is waiting for this feeder's location: set it at https://my.oceania.watch (your feeder → Set location)."
            )
        );
        assert_eq!(wait, Wait::AwaitingLocation);
    }

    #[tokio::test]
    async fn an_address_that_never_answers_does_not_block_the_others() {
        // a full backlog: the kernel leaves further connections unanswered
        let dead = tokio::net::TcpSocket::new_v4().unwrap();
        dead.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let dead = dead.listen(0).unwrap();
        let dead_at = dead.local_addr().unwrap();
        let mut fill = Vec::new();
        while let Ok(Ok(s)) = timeout(Duration::from_millis(200), TcpStream::connect(dead_at)).await
        {
            fill.push(s);
        }
        let good = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let good_at = good.local_addr().unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let refused = closed.local_addr().unwrap();
        drop(closed);
        let s = timeout(
            Duration::from_secs(2),
            connect_any(vec![dead_at, refused, good_at], Duration::from_millis(50)),
        )
        .await
        .expect("in time")
        .unwrap();
        assert_eq!(s.peer_addr().unwrap(), good_at);
        let e = connect_any(vec![refused], NEXT_ADDRESS).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionRefused);
        assert!(connect_any(vec![], NEXT_ADDRESS).await.is_err());
    }
}
