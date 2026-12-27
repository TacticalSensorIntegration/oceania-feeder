//! The local link endpoint: HTTP on `127.0.0.1:<link_port>` while `oceania-feeder run` is running,
//! for the Windows tray's page (through the tray's own local server). It starts the code flow of
//! [`crate::link`] in the background and reports its state; no password, token or device code
//! ever passes through it.
//!
//! - `GET /api/link` → the state (below).
//! - `POST /api/link/start`, body empty or `{"replace": true}` → starts linking and answers at
//!   once with the state, normally `starting`; the page then polls `GET /api/link`. While a flow
//!   is running, its state is returned and nothing new is started.
//! - `POST /api/link/cancel` → stops a running flow (answering within a moment, with
//!   `cancelling` if a check already sent to the server is still on its way), or clears a shown
//!   error; the state.
//!
//! The state is one JSON object:
//!
//! - `state`: `unlinked`, `starting` (the code is being fetched), `waiting` (with
//!   `verification_uri`, `verification_uri_complete`, `user_code` and `expires_in` seconds),
//!   `cancelling`, `linked`, or `error` (with a stable `code`, a `message` for someone without a
//!   terminal, and `retry_after` seconds with the code `rate_limited`).
//! - `linked` always; `server` when the settings can be read; `uuid` when linked (also while a
//!   new link is waiting or failed: the feeder keeps feeding as before) and `name` when this run
//!   learned it.
//! - `beast` and `mlat` when linked: `{state, message, since}` with `state` one of `connected`,
//!   `connecting`, `rejected` (the server refuses the token: link again), `waiting_location`
//!   (MLAT: set the location on the website), `waiting_approval`, `waiting_local` (the receiver
//!   program isn't connected), `retrying`, `port_busy` or `starting`.
//! - `flow` (an id) and `replace` while a flow runs; `last` once one has ended since the helper
//!   started: `{id, result, at}` with `result` one of `linked` (then also `replaced`),
//!   `cancelled`, `denied`, `expired` or `error` (the last three with the error's `code`). Ids
//!   differ for every flow and every start of the helper, so a page that saw `flow` X and then
//!   sees neither `flow` X nor `last.id` X knows the helper restarted and the code is gone.
//!
//! Every request must carry `X-Feeder: 1`, a `Host` of `127.0.0.1:<port>` or `localhost:<port>`
//! and, if it has an `Origin`, the tray page's; anything else is 403 before its body is looked
//! at. A browser can't add `X-Feeder` across sites without a preflight, which is refused like any
//! other request, and no CORS header is ever sent. Bodies are at most 8 KiB.
//!
//! A program running on this computer can still call it (as it can run `oceania-feeder link` where
//! it may write the settings): it gets a link and code to approve on the website, never a token.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use rand::Rng;
use serde_json::{Map, Value, json};
use tokio::{
    io::AsyncWriteExt,
    net::TcpStream,
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    config::{self, Config, ConfigError},
    http::{self, Refusal, Request},
    link::{self, Why},
    log, status,
    tls::Tls,
    tunnel,
};

/// The tray's local page ([`crate::tray`]), unless `FEEDER_MAP_PORT` moves it.
pub const TRAY_PORT: u16 = 8504;

/// Largest request body.
const MAX_BODY: usize = 8 * 1024;
/// Requests and the flow at once; further connections are dropped.
const MAX_TASKS: usize = 17;
/// How long a request may take to arrive.
const READ_WAIT: Duration = Duration::from_secs(5);
/// How long an answer may take to be written.
const WRITE_WAIT: Duration = Duration::from_secs(5);
/// How long `cancel` waits for the flow to end before answering `cancelling` (it ends at once
/// unless a check already sent to the server is on its way).
const CANCEL_WAIT: Duration = Duration::from_millis(300);
const STEP: Duration = Duration::from_millis(25);

#[derive(Debug, Clone)]
pub struct Options {
    /// The origins a request may come from (the tray's page); a request without `Origin` (the
    /// tray's proxy) is fine.
    pub origins: Vec<String>,
    pub timing: link::Timing,
}

impl Options {
    /// For a tray page on `127.0.0.1:<port>`.
    pub fn for_tray_port(port: u16) -> Options {
        Options {
            origins: vec![
                format!("http://127.0.0.1:{port}"),
                format!("http://localhost:{port}"),
            ],
            timing: link::Timing::REAL,
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Options::for_tray_port(TRAY_PORT)
    }
}

/// What the Windows feeder service reads: whether this computer is linked and as which feeder.
/// Never the token.
pub fn link_ini(c: &Config) -> String {
    match (&c.token, c.uuid) {
        (Some(_), Some(u)) => format!("linked=1\r\nuuid={}\r\n", u.hyphenated()),
        _ => "linked=0\r\n".to_owned(),
    }
}

/// Where `link.ini` is kept: in the state directory, beside `status.json`, so the settings file
/// (with the token) can sit in a folder ordinary users can't read.
pub fn link_ini_path(state_dir: &Path) -> PathBuf {
    state_dir.join("link.ini")
}

/// Writes `link.ini` atomically (a new file next to it, renamed over the old one); its folder is
/// made if missing.
pub fn write_link_ini(path: &Path, text: &str) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_owned(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "link.ini".into());
    // A name nobody can have put there first, and never an existing file (or link) opened.
    let tmp = dir.join(format!(".{name}.{:016x}.tmp", rand::rng().random::<u64>()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// A flow that failed, as the page gets it.
#[derive(Clone)]
struct Failure {
    code: &'static str,
    message: String,
    retry_after: Option<u64>,
}

impl Failure {
    fn internal() -> Failure {
        Failure {
            code: "internal",
            message: "Linking stopped unexpectedly. Nothing was changed; please try again.".into(),
            retry_after: None,
        }
    }

    /// The page's own words for each kind of failure: its reader has no terminal, so nothing
    /// here names a command.
    fn of(why: Why) -> Failure {
        let mut retry_after = None;
        let (code, message) = match why {
            Why::Denied => (
                "denied",
                "Linking was refused on the website (Deny was pressed). Nothing was changed. Start again for a new code.".to_owned(),
            ),
            Why::Expired => (
                "expired",
                "The code wasn't approved in time. Nothing was changed. Start again for a new code.".to_owned(),
            ),
            Why::RateLimited(secs) => {
                retry_after = Some(secs);
                (
                    "rate_limited",
                    format!(
                        "There have been too many link attempts from this internet connection. Please wait {} and try again.",
                        status::span(secs.max(1))
                    ),
                )
            }
            Why::Busy => (
                "busy",
                "The server is busy right now. Nothing was changed; please try again in a few minutes.".to_owned(),
            ),
            Why::Network => (
                "network",
                "The server couldn't be reached. Check that this computer is connected to the internet, then try again.".to_owned(),
            ),
            Why::Tls => (
                "tls",
                "A secure connection to the server couldn't be made, so nothing was sent. Check this computer's date and time; antivirus software or a company network may also be in the way.".to_owned(),
            ),
            Why::Blocked => (
                "blocked",
                "The server doesn't accept connections from this network or country. This is not a problem with your account.".to_owned(),
            ),
            Why::Server => (
                "server",
                "The server gave an answer that couldn't be used. Nothing was changed; please try again later.".to_owned(),
            ),
            Why::Settings => ("settings", SETTINGS_UNREADABLE.to_owned()),
            Why::NotSaved => (
                "not_saved",
                "Linking was approved on the website, but the feeder's settings couldn't be saved on this computer. Restart the computer and link again; if it keeps happening, install the feeder again.".to_owned(),
            ),
            Why::Stopped | Why::Internal => return Failure::internal(),
        };
        Failure {
            code,
            message,
            retry_after,
        }
    }

    /// Settings that can't be used, with no flow running.
    fn settings(e: &ConfigError) -> Failure {
        let message = match e {
            ConfigError::Invalid { .. } => {
                "The feeder's saved settings on this computer are damaged. Link this computer again to replace them."
            }
            _ => SETTINGS_UNREADABLE,
        };
        Failure {
            code: "settings",
            message: message.to_owned(),
            retry_after: None,
        }
    }
}

const SETTINGS_UNREADABLE: &str = "The feeder's saved settings on this computer can't be read. Restart the computer; if it stays like this, install the feeder again.";

/// Where linking from the page stands.
#[derive(Clone)]
enum Flow {
    Idle,
    /// Asking the server for a code.
    Starting,
    /// A code is shown; the helper polls.
    Waiting {
        uri: String,
        user_code: String,
        expires: Instant,
    },
    /// Linking stopped with this to say.
    Failed(Failure),
}

/// How the last flow ended.
#[derive(Clone)]
struct Last {
    run: u64,
    result: &'static str,
    at: u64,
    /// Linked: the feeder this computer already was kept its place.
    replaced: Option<bool>,
    code: Option<&'static str>,
}

struct Inner {
    flow: Flow,
    /// Which flow is the current one.
    run: u64,
    /// The current flow offers to keep this computer's feeder.
    replace: bool,
    /// Stops the running flow; there is one exactly while a flow runs.
    stop: Option<oneshot::Sender<()>>,
    /// Cancel was asked of the running flow.
    cancelled: bool,
    /// A start asked for while the cancelled flow was still ending: begun when it has.
    next: Option<bool>,
    /// The feeder's name, as the server gave it when this run linked it.
    name: Option<(Uuid, String)>,
    last: Option<Last>,
}

struct Shared {
    inner: Mutex<Inner>,
    /// Different at every start, so flow ids never repeat across restarts of the helper.
    boot: u32,
}

impl Shared {
    fn new() -> Shared {
        Shared {
            inner: Mutex::new(Inner {
                flow: Flow::Idle,
                run: 0,
                replace: false,
                stop: None,
                cancelled: false,
                next: None,
                name: None,
                last: None,
            }),
            boot: rand::rng().random(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn running(&self) -> bool {
        self.lock().stop.is_some()
    }

    fn id(&self, run: u64) -> String {
        format!("{:08x}-{run}", self.boot)
    }
}

/// A flow to run, sent to [`serve`] (which owns the tasks, so they end with it).
struct Begin {
    run: u64,
    replace: bool,
    stop: oneshot::Receiver<()>,
}

/// Begins a flow; nothing is running.
fn begin(g: &mut Inner, to: &mpsc::UnboundedSender<Begin>, replace: bool) {
    let (stop, stopped) = oneshot::channel();
    g.run += 1;
    g.flow = Flow::Starting;
    g.replace = replace;
    g.cancelled = false;
    g.next = None;
    g.stop = Some(stop);
    let begun = to.send(Begin {
        run: g.run,
        replace,
        stop: stopped,
    });
    if begun.is_err() {
        g.stop = None;
        g.flow = Flow::Failed(Failure::internal());
        g.last = Some(Last {
            run: g.run,
            result: "error",
            at: status::unix_now(),
            replaced: None,
            code: Some("internal"),
        });
    }
}

struct Ctx {
    shared: Arc<Shared>,
    port: u16,
    config_path: PathBuf,
    origins: Vec<String>,
    /// The feed links' state, for `beast` and `mlat` in the answer.
    feeds: Option<status::Shared>,
    begin: mpsc::UnboundedSender<Begin>,
    /// The network around this feeder, for the map's Network view.
    around: crate::around::Around,
}

/// Serves the endpoint on `127.0.0.1:<port>`. Never returns; dropping it stops the listener, the
/// open requests and a flow in progress. `feeds` is the running links' status, if there are any.
pub async fn serve(
    port: u16,
    config_path: &Path,
    tls: &Tls,
    feeds: Option<&status::Shared>,
    o: &Options,
) {
    let listener = loop {
        match tunnel::bind_local(port).await {
            Ok(l) => break l,
            Err(e) => {
                let why = if e.kind() == io::ErrorKind::AddrInUse {
                    "the port is already in use by another program (another copy of oceania-feeder?)"
                        .to_owned()
                } else {
                    log::redact(&e.to_string())
                };
                log::problem(
                    "link-endpoint:bind",
                    &format!(
                        "The link endpoint for the tray can't listen on 127.0.0.1:{port}: {why}. Linking from the tray won't work until it can; another port can be set with link_port in the settings file."
                    ),
                );
                sleep(Duration::from_secs(5)).await;
            }
        }
    };
    log::info(&format!(
        "The link endpoint for the tray listens on 127.0.0.1:{port}."
    ));
    let (begin, mut begins) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared::new());
    let ctx = Arc::new(Ctx {
        shared: shared.clone(),
        port,
        config_path: config_path.to_owned(),
        origins: o.origins.clone(),
        feeds: feeds.cloned(),
        begin: begin.clone(),
        around: crate::around::Around::new(tls.clone()),
    });
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((s, peer)) => {
                    if peer.ip().is_loopback() && tasks.len() < MAX_TASKS {
                        tasks.spawn(connection(s, ctx.clone()));
                    }
                }
                Err(e) => {
                    log::problem(
                        "link-endpoint:accept",
                        &format!(
                            "The link endpoint couldn't accept a connection: {}.",
                            log::redact(&e.to_string())
                        ),
                    );
                    sleep(Duration::from_millis(500)).await;
                }
            },
            Some(b) = begins.recv() => {
                let args = link::Args {
                    config_path: config_path.to_owned(),
                    server: None,
                    replace: b.replace,
                    config_group: None,
                    timing: o.timing,
                };
                tasks.spawn(flow(shared.clone(), begin.clone(), b.run, args, tls.clone(), b.stop));
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
}

/// What the flow has to say goes to the page as state: only the link and code are kept.
struct Page<'a> {
    shared: &'a Shared,
    run: u64,
}

impl link::Say for Page<'_> {
    fn say(&mut self, _words: &str) {}

    fn code(&mut self, uri: &str, user_code: &str, lifetime: Duration) {
        let mut g = self.shared.lock();
        if g.run == self.run {
            g.flow = Flow::Waiting {
                uri: uri.to_owned(),
                user_code: user_code.to_owned(),
                expires: Instant::now() + lifetime,
            };
        }
    }
}

/// Ends the flow's state however the flow ends (a panic included).
struct Ending<'a> {
    shared: &'a Shared,
    begin: mpsc::UnboundedSender<Begin>,
    run: u64,
    result: Option<Result<link::Outcome, link::LinkError>>,
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        let mut g = self.shared.lock();
        if g.run != self.run {
            return;
        }
        g.stop = None;
        let cancelled = std::mem::take(&mut g.cancelled);
        let next = g.next.take();
        let mut last = Last {
            run: self.run,
            result: "error",
            at: status::unix_now(),
            replaced: None,
            code: None,
        };
        g.flow = match self.result.take() {
            Some(Ok(done)) => {
                log::info(&format!(
                    "Linked from the tray as feeder {}.",
                    done.feeder_uuid
                ));
                g.name = Some((done.feeder_uuid, done.feeder_name));
                last.result = "linked";
                last.replaced = Some(done.replaced);
                Flow::Idle
            }
            Some(Err(e)) if cancelled || e.why == Why::Stopped => {
                log::info("Linking from the tray was cancelled; nothing was changed.");
                last.result = "cancelled";
                Flow::Idle
            }
            Some(Err(e)) => {
                log::info(&format!(
                    "Linking from the tray stopped: {}",
                    log::redact(&e.to_string())
                ));
                let f = Failure::of(e.why);
                last.result = match e.why {
                    Why::Denied => "denied",
                    Why::Expired => "expired",
                    _ => "error",
                };
                last.code = Some(f.code);
                Flow::Failed(f)
            }
            None => {
                last.code = Some("internal");
                Flow::Failed(Failure::internal())
            }
        };
        let start_next = last.result == "cancelled";
        g.last = Some(last);
        if let (Some(replace), true) = (next, start_next) {
            begin(&mut g, &self.begin, replace);
        }
    }
}

async fn flow(
    shared: Arc<Shared>,
    begin: mpsc::UnboundedSender<Begin>,
    run: u64,
    args: link::Args,
    tls: Tls,
    stop: oneshot::Receiver<()>,
) {
    log::info("Linking was started from the tray; waiting for approval on the website.");
    let mut ending = Ending {
        shared: &shared,
        begin,
        run,
        result: None,
    };
    let mut page = Page {
        shared: &shared,
        run,
    };
    let stop = async {
        // The sender lives in the state as long as this flow does.
        if stop.await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    ending.result = Some(link::link(args, &tls, &mut page, stop).await);
}

/// The flow's side of the state, copied while the lock is held.
struct Snapshot {
    flow: Flow,
    /// The running flow's id and whether it replaces, while one runs.
    running: Option<(u64, bool)>,
    /// Cancel was asked and no new start waits behind it.
    cancelling: bool,
    name: Option<(Uuid, String)>,
    last: Option<Last>,
}

fn snapshot(g: &Inner) -> Snapshot {
    Snapshot {
        flow: match (&g.flow, g.cancelled, g.next) {
            // A start waits for the cancelled flow to end: as good as starting.
            (_, true, Some(_)) => Flow::Starting,
            (f, _, _) => f.clone(),
        },
        running: g.stop.is_some().then(|| {
            (
                g.run + u64::from(g.next.is_some()),
                g.next.unwrap_or(g.replace),
            )
        }),
        cancelling: g.stop.is_some() && g.cancelled && g.next.is_none(),
        name: g.name.clone(),
        last: g.last.clone(),
    }
}

/// One feed link for the page: a state it can switch on, and words for its reader.
fn feed(l: &status::Link) -> Value {
    use status::{Reason as R, State as S};
    let retrying;
    let (state, message) = match (l.state, l.reason) {
        (S::Connected, _) => ("connected", "Connected to the server."),
        (S::Waiting | S::Connecting, Some(R::Rejected)) => (
            "rejected",
            "The website no longer accepts this computer's link: the feeder was removed there, or linked again from somewhere else. Link this computer again.",
        ),
        (S::Waiting | S::Connecting, Some(R::WaitingLocation)) => (
            "waiting_location",
            "MLAT is waiting for this feeder's location. Set it on the website: your feeder, then Set location.",
        ),
        (S::Waiting | S::Connecting, Some(R::WaitingApproval)) => (
            "waiting_approval",
            "This feeder is waiting for approval by the network's administrators. MLAT starts once it is approved.",
        ),
        (S::Connecting, _) => ("connecting", "Connecting to the server."),
        (S::Waiting, _) => {
            // The link's own words, unless they are written for a command line.
            let cli = ["`", "oceania-feeder", "sudo", "settings file", "--"];
            retrying = if cli.iter().any(|c| l.message.contains(c)) {
                "Not connected to the server right now. It is tried again automatically."
            } else {
                l.message.as_str()
            };
            ("retrying", retrying)
        }
        (S::WaitingForLocal, _) => (
            "waiting_local",
            "Waiting for the receiver program on this computer to connect.",
        ),
        (S::PortBusy, _) => (
            "port_busy",
            "Another program on this computer is using a port the feeder needs. Restart the computer; if it stays like this, install the feeder again.",
        ),
        (S::Starting | S::NotLinked, _) => ("starting", "Starting."),
    };
    json!({"state": state, "message": message, "since": l.since})
}

/// The state as the page gets it.
fn state(ctx: &Ctx) -> Value {
    state_with(ctx, || config::load_or_default(&ctx.config_path))
}

/// The flow's state is copied first and the settings read after it: a flow that saves and ends
/// in between then reads as still waiting, at worst; never as `unlinked` with nothing running.
fn state_with(ctx: &Ctx, read: impl FnOnce() -> Result<Config, ConfigError>) -> Value {
    let snap = snapshot(&ctx.shared.lock());
    render(ctx, snap, read())
}

fn render(ctx: &Ctx, snap: Snapshot, settings: Result<Config, ConfigError>) -> Value {
    let mut m = Map::new();
    let (linked, problem) = match &settings {
        Ok(c) => {
            m.insert("server".into(), json!(c.server.to_string()));
            (c.uuid.filter(|_| c.token.is_some()), None)
        }
        Err(e) => (None, Some(Failure::settings(e))),
    };
    m.insert("linked".into(), json!(linked.is_some()));
    if let Some(u) = linked {
        m.insert("uuid".into(), json!(u.hyphenated().to_string()));
        if let Some((_, name)) = snap.name.as_ref().filter(|(named, _)| *named == u) {
            m.insert("name".into(), json!(name));
        }
        if let Some(feeds) = &ctx.feeds {
            let s = feeds.snapshot();
            m.insert("beast".into(), feed(&s.beast));
            m.insert("mlat".into(), feed(&s.mlat));
        }
    }
    if let Some((run, replace)) = snap.running {
        m.insert("flow".into(), json!(ctx.shared.id(run)));
        m.insert("replace".into(), json!(replace));
    }
    if let Some(l) = &snap.last {
        let mut last = Map::new();
        last.insert("id".into(), json!(ctx.shared.id(l.run)));
        last.insert("result".into(), json!(l.result));
        last.insert("at".into(), json!(l.at));
        if let Some(r) = l.replaced {
            last.insert("replaced".into(), json!(r));
        }
        if let Some(c) = l.code {
            last.insert("code".into(), json!(c));
        }
        m.insert("last".into(), Value::Object(last));
    }
    let mut failure = None;
    let name = match &snap.flow {
        _ if snap.cancelling => "cancelling",
        Flow::Starting => "starting",
        Flow::Waiting {
            uri,
            user_code,
            expires,
        } => {
            m.insert("verification_uri".into(), json!(uri));
            m.insert(
                "verification_uri_complete".into(),
                json!(format!("{uri}?code={user_code}")),
            );
            m.insert("user_code".into(), json!(user_code));
            let left = expires.saturating_duration_since(Instant::now());
            m.insert("expires_in".into(), json!(left.as_secs()));
            "waiting"
        }
        Flow::Failed(f) => {
            failure = Some(f.clone());
            "error"
        }
        Flow::Idle if problem.is_some() => {
            failure = problem;
            "error"
        }
        Flow::Idle if linked.is_some() => "linked",
        Flow::Idle => "unlinked",
    };
    m.insert("state".into(), json!(name));
    if let Some(f) = failure {
        m.insert("code".into(), json!(f.code));
        m.insert("message".into(), json!(f.message));
        if let Some(secs) = f.retry_after {
            m.insert("retry_after".into(), json!(secs));
        }
    }
    Value::Object(m)
}

/// Waits (in steps) until `done` or `at_most` has passed.
async fn wait_for(at_most: Duration, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + at_most;
    while !done() && Instant::now() < end {
        sleep(STEP).await;
    }
}

/// Starts a flow unless one runs, and answers at once: the page polls for the code.
fn start(ctx: &Ctx, replace: bool) -> Value {
    let snap = {
        let mut g = ctx.shared.lock();
        if g.stop.is_none() {
            begin(&mut g, &ctx.begin, replace);
        } else if g.cancelled {
            // The cancelled flow is finishing a check already sent: start when it has ended.
            g.next = Some(replace);
        }
        snapshot(&g)
    };
    render(ctx, snap, config::load_or_default(&ctx.config_path))
}

async fn cancel(ctx: &Ctx) -> Value {
    {
        let mut g = ctx.shared.lock();
        g.next = None;
        match g.stop.take() {
            Some(stop) => {
                g.cancelled = true;
                let _ = stop.send(());
                // The flow is still there until it notices: keep `stop` meaning "running".
                let (again, _) = oneshot::channel();
                g.stop = Some(again);
            }
            None => g.flow = Flow::Idle,
        }
    }
    wait_for(CANCEL_WAIT, || !ctx.shared.running()).await;
    state(ctx)
}

/// Whether the request passes the guards: `X-Feeder: 1`, our own `Host`, and no foreign `Origin`.
fn allowed(r: &Request, port: u16, origins: &[String]) -> bool {
    let host_ok = match r.header("host")[..] {
        [host] => {
            host.eq_ignore_ascii_case(&format!("127.0.0.1:{port}"))
                || host.eq_ignore_ascii_case(&format!("localhost:{port}"))
        }
        _ => false,
    };
    let origin_ok = match r.header("origin")[..] {
        [] => true,
        [one] => origins.iter().any(|o| o == one),
        _ => false,
    };
    r.header("x-feeder") == ["1"] && host_ok && origin_ok
}

/// `start`'s body: nothing, or a JSON object whose `replace`, if there, is true or false.
fn wants_replace(body: &[u8]) -> Result<bool, Refusal> {
    const BAD: Refusal = (400, "the body should be empty or {\"replace\": true}");
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(false);
    }
    let v: Value = serde_json::from_slice(body).map_err(|_| BAD)?;
    let o = v.as_object().ok_or(BAD)?;
    match o.get("replace") {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(BAD),
    }
}

async fn route(r: &Request, ctx: &Ctx) -> Result<Value, Refusal> {
    if let Some(kind) = crate::around::Kind::from_path(&r.path) {
        if r.method != "GET" {
            return Err((405, "method not allowed"));
        }
        let nm = crate::around::radius(&r.query).ok_or((400, "bad request"))?;
        let cfg = config::load_or_default(&ctx.config_path)
            .map_err(|_| (409, "The settings file can't be read."))?;
        return ctx.around.get(&cfg, kind, nm).await;
    }
    let post = match r.path.as_str() {
        "/api/link" => false,
        "/api/link/start" | "/api/link/cancel" => true,
        _ => return Err((404, "not found")),
    };
    if r.method != if post { "POST" } else { "GET" } {
        return Err((405, "method not allowed"));
    }
    Ok(match r.path.as_str() {
        "/api/link/start" => start(ctx, wants_replace(&r.body)?),
        "/api/link/cancel" => cancel(ctx).await,
        _ => state(ctx),
    })
}

/// The guards come before anything else about a request.
async fn read_request(s: &mut TcpStream, ctx: &Ctx) -> Result<Request, Refusal> {
    http::read(s, MAX_BODY, |r| {
        if allowed(r, ctx.port, &ctx.origins) {
            Ok(())
        } else {
            Err((403, "forbidden"))
        }
    })
    .await
}

async fn connection(mut s: TcpStream, ctx: Arc<Ctx>) {
    let answer = match timeout(READ_WAIT, read_request(&mut s, &ctx)).await {
        Err(_) => return,
        Ok(Ok(r)) => route(&r, &ctx).await,
        Ok(Err(refusal)) => Err(refusal),
    };
    let (status, body) = match answer {
        Ok(v) => (200, v),
        Err((status, words)) => (status, json!({"error": words})),
    };
    let body = body.to_string();
    let out = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{body}",
        http::reason(status),
        body.len()
    );
    let _ = timeout(WRITE_WAIT, async {
        if s.write_all(out.as_bytes()).await.is_err() || s.shutdown().await.is_err() {
            return;
        }
        http::drain(&mut s).await;
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The poll that lands as the flow succeeds: the settings were read a moment before the
    /// save, and the flow has ended by the time its state is looked at.
    #[test]
    fn a_poll_at_the_moment_of_success_never_reads_unlinked() {
        let (begin, _begins) = mpsc::unbounded_channel();
        let ctx = Ctx {
            shared: Arc::new(Shared::new()),
            port: 1,
            config_path: PathBuf::from("unused"),
            origins: Vec::new(),
            feeds: None,
            begin,
            around: crate::around::Around::new(crate::tls::Tls::webpki()),
        };
        {
            let mut g = ctx.shared.lock();
            g.run = 1;
            g.stop = Some(oneshot::channel().0);
            g.flow = Flow::Waiting {
                uri: "https://my.example.net/link".into(),
                user_code: "BCDF-GHJK".into(),
                expires: Instant::now() + Duration::from_secs(60),
            };
        }
        let v = state_with(&ctx, || {
            let before_the_save = Config::default();
            let mut g = ctx.shared.lock();
            g.stop = None;
            g.flow = Flow::Idle;
            Ok(before_the_save)
        });
        assert_eq!(v["state"], json!("waiting"), "{v}");
        // The next poll sees it ended.
        assert_eq!(
            state_with(&ctx, || Ok(Config::default()))["state"],
            json!("unlinked")
        );
    }

    #[test]
    fn replace_is_read_only_from_an_object() {
        assert_eq!(wants_replace(b""), Ok(false));
        assert_eq!(wants_replace(b" \r\n"), Ok(false));
        assert_eq!(wants_replace(b"{}"), Ok(false));
        assert_eq!(wants_replace(b"{\"replace\":true,\"other\":1}"), Ok(true));
        assert!(wants_replace(b"true").is_err());
        assert!(wants_replace(b"{\"replace\":1}").is_err());
    }
}
