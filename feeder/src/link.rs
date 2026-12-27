//! `oceania-feeder link`: links this receiver to an account with a code (the device-code flow,
//! as RFC 8628), and stores the feeder's token.
//!
//! The calls are the portal's `server/portal/src/link_flow.rs`, on the feed host:
//! `POST /api/link/start` `{feeder_kind, software, replace_uuid?}` → `{device_code, user_code,
//! verification_uri, verification_uri_complete, expires_in, interval}`, then
//! `POST /api/link/poll` `{device_code}` → 400 `{"error": "authorization_pending" | "slow_down" |
//! "expired_token" | "access_denied"}` (the first two with `interval`), or once the owner
//! approved it on the website, 200 `{feeder_uuid, feeder_token, feeder_name}`. Other errors
//! are `{"error": …}`; 429 and 503 carry `Retry-After`.
//!
//! No password is asked for or sent. The `device_code` is the secret that collects the token:
//! it goes only to the configured server over verified TLS, with no proxy and no redirects,
//! and is never printed.

use std::{
    error::Error as _,
    fmt,
    future::Future,
    io,
    path::PathBuf,
    pin::Pin,
    time::{Duration, Instant},
};

use rand::Rng;
use reqwest::{StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    config::{self, Config, ConfigError, Server, Token},
    log, status,
    tls::Tls,
    tunnel,
};

/// The longest `Retry-After` waited out; a longer one is reported instead.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// Waits for `Retry-After` in a row at most.
const MAX_WAITS: usize = 5;
/// Codes fetched at most (each lives an hour): a day of waiting.
const MAX_CODES: usize = 24;
/// Polls in a row that may fail on the network or a busy server before linking stops.
const MAX_POLL_FAILURES: usize = 12;
/// The poll interval when the server gives none (RFC 8628's default), and its bounds.
const DEFAULT_INTERVAL: u64 = 5;
const MAX_INTERVAL: Duration = Duration::from_secs(60);
/// The longest code lifetime believed.
const MAX_LIFETIME: u64 = 24 * 3600;
/// RFC 8628: `slow_down` without an interval adds this.
const SLOW_DOWN_STEP: Duration = Duration::from_secs(5);
/// Largest answer read.
const MAX_BODY: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// What the command line gave.
pub struct Args {
    pub config_path: PathBuf,
    /// Overrides the config's server (and the default).
    pub server: Option<String>,
    /// Send the configured feeder's UUID, so the page offers Replace preselected.
    pub replace: bool,
    /// Linux: give the written config to this group, mode 0640 (see [`config::save_for_group`]).
    pub config_group: Option<String>,
    pub timing: Timing,
}

/// How often things happen while waiting; [`Timing::REAL`] outside tests.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The shortest wait between polls (the server's `interval` 0 means this).
    pub min_interval: Duration,
    /// How long past its `expires_in` a code is still polled before a new one is fetched.
    pub code_grace: Duration,
    /// How often "Still waiting for approval" is printed.
    pub reminder_every: Duration,
}

impl Timing {
    pub const REAL: Timing = Timing {
        min_interval: Duration::from_secs(1),
        code_grace: Duration::from_secs(60),
        reminder_every: Duration::from_secs(600),
    };
}

/// The domain verification links must be on: the feed host's parent (feed.oceania.watch →
/// oceania.watch), or the host itself when it has only two labels or one.
///
/// So a custom `--server` must be a host name at least two labels below a public suffix
/// (feed.example.net, not example.net, whose parent would be the suffix itself); an IP address
/// as the server can't link, as no link is ever on it.
pub fn link_domain(server: &Server) -> String {
    let host = server.host();
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() > 2 {
        labels[1..].join(".")
    } else {
        host.to_owned()
    }
}

/// The verification link `uri` if it is plainly `https://<link domain or a subdomain>/link`:
/// printable ASCII, no user name, port, query or fragment. Otherwise it is not shown.
pub fn check_link(server: &Server, uri: &str) -> Result<String, LinkError> {
    let domain = link_domain(server);
    let refuse = || {
        LinkError::new(
            Why::Server,
            format!("The server sent a link that isn't on {domain}; not showing it."),
        )
    };
    if uri.is_empty() || uri.len() > 200 || !uri.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(refuse());
    }
    let url = Url::parse(uri).map_err(|_| refuse())?;
    let plain = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.path() == "/link"
        && url.query().is_none()
        && url.fragment().is_none();
    let host = url
        .domain()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let on_domain = host == domain || host.ends_with(&format!(".{domain}"));
    if !plain || !on_domain {
        return Err(refuse());
    }
    Ok(url.as_str().to_owned())
}

/// Where the lines for the user go: the terminal, a list in tests, or the local link endpoint
/// (which shows the link and code on the tray's page instead).
pub trait Say: Send {
    fn say(&mut self, words: &str);

    /// A code to show: the checked link, the code to enter there and how long it works. The full
    /// link is built here from the checked `uri`.
    fn code(&mut self, uri: &str, user_code: &str, lifetime: Duration) {
        let minutes = lifetime.as_secs().div_ceil(60).max(1);
        self.say(
            "To link this feeder, open the link below and sign in (or create an account), then approve it:",
        );
        self.say(&format!("Open: {uri}?code={user_code}"));
        self.say(&format!("Or go to {uri} and enter: {user_code}"));
        self.say(&format!(
            "Waiting for approval (the code works for {minutes} minutes; Ctrl-C stops)…"
        ));
    }
}

/// Standard output, a line at a time (so a run over ssh without a terminal shows the link at once).
pub struct Terminal;

impl Say for Terminal {
    fn say(&mut self, words: &str) {
        println!("{words}");
    }
}

/// Records what was said, for tests.
#[derive(Default)]
pub struct Recorded {
    pub said: Vec<String>,
}

impl Say for Recorded {
    fn say(&mut self, words: &str) {
        self.said.push(words.to_owned());
    }
}

#[derive(Debug)]
pub struct Outcome {
    pub feeder_uuid: Uuid,
    pub feeder_name: String,
    /// The configured feeder was kept (its token replaced).
    pub replaced: bool,
}

/// The kind of reason linking stopped, for a caller that words it itself (the local link
/// endpoint: its page has no terminal to "run `oceania-feeder link`" in).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Stopped here (Ctrl-C, or Cancel on the page).
    Stopped,
    /// Deny was pressed on the website.
    Denied,
    /// No code was approved in time.
    Expired,
    /// Too many link requests from this address; the seconds the server asks to wait.
    RateLimited(u64),
    /// The server is busy.
    Busy,
    /// The server couldn't be reached.
    Network,
    /// The server's identity couldn't be verified.
    Tls,
    /// A country or network rule in front of the server refused the request.
    Blocked,
    /// The server answered something unusable.
    Server,
    /// The settings file (or an option about it) can't be used.
    Settings,
    /// Approved, but the settings file couldn't be written.
    NotSaved,
    /// A fault here.
    Internal,
}

/// Why linking stopped: its kind, and plain words for the command line.
#[derive(Debug)]
pub struct LinkError {
    pub why: Why,
    words: String,
}

impl LinkError {
    fn new(why: Why, words: impl Into<String>) -> LinkError {
        LinkError {
            why,
            words: words.into(),
        }
    }
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.words)
    }
}

impl std::error::Error for LinkError {}

fn fail<T>(why: Why, words: impl Into<String>) -> Result<T, LinkError> {
    Err(LinkError::new(why, words))
}

const UNREADABLE: &str =
    "The server's answer couldn't be read. Nothing was changed; try again later.";

/// Text from the server shown to the user: printable characters only, and short.
fn printable(s: &str) -> String {
    log::shown(s, 200)
}

/// A user code as shown: A-Z, 0-9 and dashes, 16 characters at most.
fn usable_code(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 16
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
}

/// The server's interval in seconds, within bounds.
fn interval_of(secs: u64, t: Timing) -> Duration {
    Duration::from_secs(secs).clamp(t.min_interval, MAX_INTERVAL)
}

/// `d` plus up to a tenth more, so feeders started together drift apart; never less than `d`.
fn jittered(d: Duration) -> Duration {
    let extra = rand::rng().random_range(0..=d.as_millis() as u64 / 10);
    d + Duration::from_millis(extra)
}

#[derive(Serialize)]
struct StartBody {
    feeder_kind: &'static str,
    software: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    replace_uuid: Option<Uuid>,
}

#[derive(Serialize)]
struct PollBody<'a> {
    device_code: &'a str,
}

#[derive(Deserialize)]
struct Started {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct Collected {
    feeder_uuid: Uuid,
    feeder_token: String,
    #[serde(default)]
    feeder_name: String,
}

#[derive(Deserialize, Default)]
struct ErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default)]
    interval: Option<u64>,
}

struct Answer {
    status: StatusCode,
    retry_after: Option<u64>,
    cloudflare: bool,
    body: Vec<u8>,
}

impl Answer {
    fn error(&self) -> ErrorBody {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
}

/// This program as the website shows it.
fn software() -> String {
    format!("oceania-feeder {}", env!("CARGO_PKG_VERSION"))
}

fn feeder_kind() -> &'static str {
    if cfg!(windows) { "windows" } else { "linux" }
}

const STOPPED: &str = "Stopped. Nothing was changed.";
/// Said before the next code, whichever way the last one ended (past its lifetime, or
/// `expired_token`: expired, used or withdrawn on the server).
const EXPIRED: &str = "The code expired (or was withdrawn) before it was used; here is a new one.";

/// Ctrl-C: it cancels waits and asking for a code, never a poll already sent (its answer may
/// carry the only copy of the token).
struct Stopper<'a> {
    fut: Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
    fired: bool,
}

impl Stopper<'_> {
    /// `f`'s result, or `None` if Ctrl-C came first (or already had).
    async fn or_stop<T>(&mut self, f: impl Future<Output = T> + Send) -> Option<T> {
        if self.fired {
            return None;
        }
        tokio::select! {
            v = f => Some(v),
            () = &mut self.fut => {
                self.fired = true;
                None
            }
        }
    }
}

/// Links this computer. `stop` (Ctrl-C) ends it at any wait, changing nothing; a poll already
/// on its way is finished first, and saved if it brings the token.
pub async fn link(
    args: Args,
    tls: &Tls,
    out: &mut dyn Say,
    stop: impl Future<Output = ()> + Send,
) -> Result<Outcome, LinkError> {
    let mut stop = Stopper {
        fut: Box::pin(stop),
        fired: false,
    };
    let t = args.timing;
    // Checked first, before any request: a typo or a group we can't use fails here.
    let config_group = match args.config_group.as_deref().map(config::resolve_group) {
        None => None,
        Some(Ok(g)) => Some(g),
        Some(Err(e)) => {
            return fail(
                Why::Settings,
                format!("--config-group: {}.", log::redact(&e.to_string())),
            );
        }
    };
    let path = args.config_path.clone();
    let existing = match config::load_or_default(&path) {
        Ok(c) => c,
        Err(e @ ConfigError::Unreadable(..)) => return fail(Why::Settings, e.to_string()),
        Err(e) => {
            out.say(&format!(
                "{e}\nLinking writes a fresh settings file in its place (default ports)."
            ));
            Config::default()
        }
    };
    let server: Server = match &args.server {
        Some(s) => s
            .parse()
            .map_err(|why| LinkError::new(Why::Settings, format!("--server {why}.")))?,
        None => existing.server.clone(),
    };
    let replace_uuid = match (args.replace, existing.uuid) {
        (true, Some(u)) => Some(u),
        // Nothing to keep (no file, one that doesn't parse, or no feeder in it): refusing would
        // leave a damaged file damaged, so this links as a new feeder.
        (true, None) => {
            out.say("The settings file has no usable feeder; linking as a new feeder instead.");
            None
        }
        (false, Some(u)) => {
            out.say(&format!(
                "This computer is already linked as feeder {u}. To keep that feeder with a new sign-in, choose Replace on the page, or stop (Ctrl-C) and run `oceania-feeder link --replace`."
            ));
            None
        }
        (false, None) => None,
    };

    let client = reqwest::Client::builder()
        .use_preconfigured_tls((*tls.client_config()).clone())
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(REQUEST_TIMEOUT)
        .user_agent(crate::USER_AGENT)
        .build()
        .map_err(|e| {
            LinkError::new(
                Why::Internal,
                format!(
                    "Couldn't set up the connection: {}.",
                    log::redact(&e.to_string())
                ),
            )
        })?;
    let start_url = format!("https://{server}/api/link/start");
    let poll_url = format!("https://{server}/api/link/poll");
    let start_body = serde_json::to_string(&StartBody {
        feeder_kind: feeder_kind(),
        software: software(),
        replace_uuid,
    })
    .unwrap_or_default();

    // Why the previous code was given up, said before asking for the next.
    let mut renewed: Option<&str> = None;
    for _ in 0..MAX_CODES {
        if let Some(why) = renewed {
            out.say(why);
        }
        let started = stop
            .or_stop(start(&client, &start_url, &start_body, &server, out))
            .await
            .ok_or_else(|| LinkError::new(Why::Stopped, STOPPED))??;
        let uri = check_link(&server, &started.verification_uri)?;
        let lifetime = Duration::from_secs(started.expires_in.unwrap_or(3600).min(MAX_LIFETIME));
        out.code(&uri, &started.user_code, lifetime);
        let began = Instant::now();
        let deadline = began + lifetime + t.code_grace;
        let mut interval = interval_of(started.interval.unwrap_or(DEFAULT_INTERVAL), t);
        // A one-off longer wait the server asked for (Retry-After).
        let mut wait_once: Option<Duration> = None;
        let mut reminded = began;
        let mut failures = 0;
        let mut trying = false;
        let poll_body = serde_json::to_string(&PollBody {
            device_code: &started.device_code,
        })
        .unwrap_or_default();
        renewed = Some(EXPIRED);
        loop {
            let wait = wait_once.take().map_or(interval, |w| w.max(interval));
            if stop
                .or_stop(tokio::time::sleep(jittered(wait)))
                .await
                .is_none()
            {
                return fail(Why::Stopped, STOPPED);
            }
            if Instant::now() >= deadline {
                break;
            }
            if reminded.elapsed() >= t.reminder_every {
                reminded = Instant::now();
                let left = lifetime.saturating_sub(began.elapsed());
                out.say(&format!(
                    "Still waiting for approval (code valid about {} more minutes)…",
                    left.as_secs().div_ceil(60)
                ));
            }
            let poll = send(&client, &poll_url, &poll_body, &server);
            tokio::pin!(poll);
            let sent = match stop.or_stop(&mut poll).await {
                Some(a) => a,
                None => {
                    out.say("Finishing the current check…");
                    poll.await
                }
            };
            let answer = match sent {
                Ok(a) => a,
                Err(Failed::Fatal(e)) => return Err(e),
                Err(Failed::Transient(_)) if stop.fired => return fail(Why::Stopped, STOPPED),
                Err(Failed::Transient(e)) => {
                    failures += 1;
                    if failures >= MAX_POLL_FAILURES {
                        return fail(e.why, format!("{e} Nothing was changed."));
                    }
                    if !trying {
                        trying = true;
                        out.say(&format!("{e} Still trying…"));
                    }
                    continue;
                }
            };
            let code = answer.status.as_u16();
            if stop.fired && code != 200 {
                return fail(Why::Stopped, STOPPED);
            }
            let busy = matches!(code, 429 | 502..=504);
            if trying && !busy {
                trying = false;
                out.say("Connected again.");
            }
            let err = answer.error();
            match code {
                200 => {
                    let c: Collected = serde_json::from_slice(&answer.body)
                        .map_err(|_| LinkError::new(Why::Server, UNREADABLE))?;
                    return finish(out, &path, existing, server.clone(), c, config_group);
                }
                400 => match err.error.as_str() {
                    "authorization_pending" => {
                        failures = 0;
                        if let Some(i) = err.interval {
                            interval = interval_of(i, t);
                        }
                    }
                    "slow_down" => {
                        failures = 0;
                        interval = err
                            .interval
                            .map_or(interval + SLOW_DOWN_STEP, |i| interval_of(i, t))
                            .min(MAX_INTERVAL);
                    }
                    "expired_token" => {
                        renewed = Some(EXPIRED);
                        break;
                    }
                    "access_denied" => {
                        return fail(
                            Why::Denied,
                            "Linking was refused on the website (Deny was pressed). Nothing was changed. Run `oceania-feeder link` again for a new code.",
                        );
                    }
                    other => {
                        return fail(
                            Why::Server,
                            format!(
                                "Unexpected answer from the server ({}). Nothing was changed; try again later.",
                                printable(other)
                            ),
                        );
                    }
                },
                _ if busy => {
                    failures += 1;
                    if failures >= MAX_POLL_FAILURES {
                        return fail(
                            Why::Busy,
                            format!(
                                "The server stayed busy (HTTP {code}). Nothing was changed; try again later."
                            ),
                        );
                    }
                    if !trying {
                        trying = true;
                        out.say(&format!("The server is busy (HTTP {code}). Still trying…"));
                    }
                    wait_once = answer
                        .retry_after
                        .map(|s| Duration::from_secs(s).min(MAX_WAIT));
                }
                _ => return Err(unexpected(&answer, &server)),
            }
        }
    }
    fail(
        Why::Expired,
        "The code was not approved in time. Nothing was changed; run `oceania-feeder link` again.",
    )
}

/// Asks for a code, waiting out short `Retry-After`s.
async fn start(
    client: &reqwest::Client,
    url: &str,
    body: &str,
    server: &Server,
    out: &mut dyn Say,
) -> Result<Started, LinkError> {
    let mut waits = 0;
    loop {
        let answer = send(client, url, body, server)
            .await
            .map_err(Failed::into_error)?;
        match answer.status.as_u16() {
            200 => {
                let s: Started = serde_json::from_slice(&answer.body)
                    .map_err(|_| LinkError::new(Why::Server, UNREADABLE))?;
                if !usable_code(&s.user_code) || s.device_code.is_empty() {
                    return fail(Why::Server, UNREADABLE);
                }
                return Ok(s);
            }
            429 | 503 => {
                let secs = answer.retry_after.unwrap_or(5);
                let (kind, why) = if answer.status == StatusCode::TOO_MANY_REQUESTS {
                    (
                        Why::RateLimited(secs.max(1)),
                        "There have been too many link requests from this address.",
                    )
                } else {
                    (Why::Busy, "The server is busy.")
                };
                if Duration::from_secs(secs) > MAX_WAIT || waits >= MAX_WAITS {
                    return fail(
                        kind,
                        format!(
                            "{why} Please try again in {}. Nothing was changed.",
                            status::span(secs.max(1))
                        ),
                    );
                }
                waits += 1;
                out.say(&format!(
                    "{why} The server asks to wait {}; waiting, then trying again…",
                    status::span(secs.max(1))
                ));
                tokio::time::sleep(Duration::from_secs(secs)).await;
            }
            400 => {
                let m = printable(&answer.error().error);
                let words = if m.is_empty() {
                    "The server didn't accept the request.".to_owned()
                } else {
                    format!("The server didn't accept the request: {m}.")
                };
                return fail(Why::Server, format!("{words} Nothing was changed."));
            }
            _ => return Err(unexpected(&answer, server)),
        }
    }
}

/// Any other answer, in plain words.
fn unexpected(answer: &Answer, server: &Server) -> LinkError {
    let code = answer.status.as_u16();
    let why = if code == 403 && answer.cloudflare {
        Why::Blocked
    } else {
        Why::Server
    };
    let words = match code {
        403 if answer.cloudflare => tunnel::CLOUDFLARE_BLOCK.to_owned(),
        403 => "The server refused the request (403 Forbidden).".to_owned(),
        404 => format!(
            "The server at {server} doesn't offer linking with a code (404 Not Found). Check the server address; it is normally {}.",
            config::DEFAULT_SERVER
        ),
        _ => {
            let m = printable(&answer.error().error);
            let detail = if m.is_empty() {
                String::new()
            } else {
                format!(": {m}")
            };
            format!(
                "Unexpected answer from the server (HTTP {code}{detail}). Nothing was changed; try again later."
            )
        }
    };
    LinkError::new(why, words)
}

/// A request that failed before an answer: worth retrying while polling, or not (TLS).
enum Failed {
    Fatal(LinkError),
    Transient(LinkError),
}

impl Failed {
    fn into_error(self) -> LinkError {
        match self {
            Failed::Fatal(e) | Failed::Transient(e) => e,
        }
    }
}

async fn send(
    client: &reqwest::Client,
    url: &str,
    body: &str,
    server: &Server,
) -> Result<Answer, Failed> {
    let mut res = client
        .post(url)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .body(body.to_owned())
        .send()
        .await
        .map_err(|e| transport_failure(&e, server))?;
    let status = res.status();
    let retry_after = res
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok());
    let headers = res.headers().clone();
    let mut body = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|e| transport_failure(&e, server))?
    {
        if body.len() + chunk.len() > MAX_BODY {
            break;
        }
        body.extend_from_slice(&chunk);
    }
    let cloudflare = tunnel::is_cloudflare(&headers, &body);
    Ok(Answer {
        status,
        retry_after,
        cloudflare,
        body,
    })
}

type Cause<'a> = &'a (dyn std::error::Error + 'static);

/// An error and its causes, looking inside io::Errors too (their `source` skips the wrapped error).
fn causes(first: Option<Cause<'_>>) -> Vec<Cause<'_>> {
    let mut out = Vec::new();
    let mut next = first;
    while let Some(c) = next {
        out.push(c);
        if out.len() > 32 {
            break;
        }
        next = match c.downcast_ref::<io::Error>().and_then(|io| io.get_ref()) {
            Some(inner) => Some(inner as Cause<'_>),
            None => c.source(),
        };
    }
    out
}

/// A failed request in plain words: the TLS and network causes as the feed links word them.
fn transport_failure(e: &reqwest::Error, server: &Server) -> Failed {
    let chain = causes(e.source());
    // A TLS failure may sit anywhere in the chain, also inside an io::Error; it never heals by
    // itself.
    if let Some(t) = chain.iter().find_map(|c| c.downcast_ref::<rustls::Error>()) {
        return Failed::Fatal(LinkError::new(
            Why::Tls,
            tunnel::classify_tls(t, server).words,
        ));
    }
    let words = if let Some(io) = chain.iter().find_map(|c| c.downcast_ref::<io::Error>()) {
        tunnel::classify_io(io, server, true).words
    } else if e.is_timeout() {
        format!("No answer from {server}. The internet connection may be down or very slow.")
    } else if e.to_string().to_ascii_lowercase().contains("dns") {
        format!(
            "Can't find {} (the DNS lookup failed). Check this computer's internet connection and DNS settings.",
            server.host()
        )
    } else {
        format!("Couldn't reach {server}: {}.", log::redact(&e.to_string()))
    };
    Failed::Transient(LinkError::new(Why::Network, words))
}

fn finish(
    out: &mut dyn Say,
    path: &std::path::Path,
    existing: Config,
    server: Server,
    c: Collected,
    config_group: Option<config::Group>,
) -> Result<Outcome, LinkError> {
    let token = Token::parse(&c.feeder_token).ok_or_else(|| {
        LinkError::new(
            Why::Server,
            "The server's answer had no usable feeder token. Nothing was changed; run `oceania-feeder link` again.",
        )
    })?;
    let replaced = existing.uuid == Some(c.feeder_uuid);
    // Read again: the code may have waited a day, and a port changed meanwhile is kept.
    let current = config::load_or_default(path).unwrap_or(existing);
    let cfg = Config {
        server,
        token: Some(token),
        uuid: Some(c.feeder_uuid),
        ..current
    };
    config::save_for_group(path, &cfg, config_group).map_err(|e| {
        LinkError::new(
            Why::NotSaved,
            format!(
                "Linked on the server, but the settings file {} couldn't be written: {}. Run `oceania-feeder link` again with permission to write it (for example with sudo).",
                path.display(),
                log::redact(&e.to_string())
            ),
        )
    })?;
    let name = printable(&c.feeder_name);
    out.say(&format!(
        "Linked. This computer feeds as \"{name}\" (feeder ID {}).",
        c.feeder_uuid
    ));
    out.say(&format!(
        "The settings are saved in {}. A running oceania-feeder picks them up within a few seconds; `oceania-feeder status` shows the connection.",
        path.display()
    ));
    if !replaced {
        out.say(
            "New feeders are checked by the network's administrators before their data is used.",
        );
    }
    Ok(Outcome {
        feeder_uuid: c.feeder_uuid,
        feeder_name: name,
        replaced,
    })
}
