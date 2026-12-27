//! What each link is doing, in plain words: kept in memory, written to `status.json` in the
//! state directory, and printed by `oceania-feeder status`.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{log, tunnel::Kind};

/// The status file is rewritten at once when a state changes, otherwise at most this often (it
/// may sit on an SD card).
pub const REWRITE_EVERY: Duration = Duration::from_secs(60);
/// A status older than this probably means the helper isn't running.
const STALE_AFTER: u64 = 3 * 60;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Starting,
    /// No token yet.
    NotLinked,
    /// The local port is taken by another program.
    PortBusy,
    /// No local program connected.
    WaitingForLocal,
    /// Waiting before the next attempt after a problem.
    Waiting,
    Connecting,
    Connected,
}

/// Why a link waits (or connects again), where the tray's page needs to tell: kept in memory
/// for the link endpoint, never written to the status file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The server refused the token (401 or close 4001).
    Rejected,
    /// MLAT close 4006: the owner hasn't set this feeder's location yet.
    WaitingLocation,
    /// MLAT close 4003: the feeder awaits approval.
    WaitingApproval,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub state: State,
    #[serde(skip)]
    pub reason: Option<Reason>,
    /// What is happening now, in plain words.
    pub message: String,
    /// Unix time the state began.
    pub since: u64,
    pub last_error: Option<String>,
    pub last_error_at: Option<u64>,
    /// Unix time of the next attempt, while waiting.
    pub next_attempt: Option<u64>,
    /// Bytes from the server to the local program.
    pub bytes_in: u64,
    /// Bytes from the local program to the server.
    pub bytes_out: u64,
    /// Connections to the server that ended and were followed by another attempt.
    pub reconnects: u64,
    pub local_port: u16,
}

impl Link {
    fn new(port: u16) -> Link {
        Link {
            state: State::Starting,
            reason: None,
            message: "Starting.".into(),
            since: unix_now(),
            last_error: None,
            last_error_at: None,
            next_attempt: None,
            bytes_in: 0,
            bytes_out: 0,
            reconnects: 0,
            local_port: port,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub version: String,
    pub pid: u32,
    /// Unix time this was written.
    pub updated: u64,
    pub server: String,
    pub uuid: Option<String>,
    /// The first 12 characters of the token only.
    pub token: Option<String>,
    pub config: String,
    /// A problem with the config file, in plain words.
    pub config_problem: Option<String>,
    pub beast: Link,
    pub mlat: Link,
}

impl Status {
    pub fn link(&self, kind: Kind) -> &Link {
        match kind {
            Kind::Beast => &self.beast,
            Kind::Mlat => &self.mlat,
        }
    }

    fn link_mut(&mut self, kind: Kind) -> &mut Link {
        match kind {
            Kind::Beast => &mut self.beast,
            Kind::Mlat => &mut self.mlat,
        }
    }
}

struct Inner {
    status: Status,
    /// Something other than the byte counts changed since the last write.
    changed: bool,
}

/// The status shared by the links and the writer.
#[derive(Clone)]
pub struct Shared(Arc<Mutex<Inner>>);

impl Shared {
    pub fn new(config_path: &Path, beast_port: u16, mlat_port: u16) -> Shared {
        Shared(Arc::new(Mutex::new(Inner {
            status: Status {
                version: env!("CARGO_PKG_VERSION").into(),
                pid: std::process::id(),
                updated: unix_now(),
                server: String::new(),
                uuid: None,
                token: None,
                config: config_path.display().to_string(),
                config_problem: None,
                beast: Link::new(beast_port),
                mlat: Link::new(mlat_port),
            },
            changed: true,
        })))
    }

    fn with<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }

    pub fn snapshot(&self) -> Status {
        self.with(|i| i.status.clone())
    }

    /// The link's new state and what it means. The time it began changes only with the state.
    /// Any [`Reason`] is forgotten.
    pub fn set(&self, kind: Kind, state: State, message: &str) {
        self.with(|i| Self::set_in(i, kind, state, message, None))
    }

    fn set_in(i: &mut Inner, kind: Kind, state: State, message: &str, reason: Option<Reason>) {
        let l = i.status.link_mut(kind);
        if l.state != state {
            l.since = unix_now();
            l.state = state;
        }
        if state != State::Waiting {
            l.next_attempt = None;
        }
        l.reason = reason;
        l.message = log::redact(message);
        i.changed = true;
    }

    /// Waiting after a problem: the problem, and when the next attempt is.
    pub fn waiting(&self, kind: Kind, problem: &str, retry_in: Duration) {
        self.waiting_because(kind, problem, retry_in, None)
    }

    /// [`Shared::waiting`], with a reason for the tray's page.
    pub fn waiting_because(
        &self,
        kind: Kind,
        problem: &str,
        retry_in: Duration,
        reason: Option<Reason>,
    ) {
        let next = unix_now() + retry_in.as_secs_f64().ceil() as u64;
        self.with(|i| {
            Self::set_in(i, kind, State::Waiting, problem, reason);
            let l = i.status.link_mut(kind);
            l.last_error = Some(log::redact(problem));
            l.last_error_at = Some(unix_now());
            l.next_attempt = Some(next);
        })
    }

    /// Connecting: `reason` is the last attempt's, kept until this one's result is known.
    pub fn connecting(&self, kind: Kind, message: &str, reason: Option<Reason>) {
        self.with(|i| Self::set_in(i, kind, State::Connecting, message, reason))
    }

    /// Waiting before reconnecting after an ordinary end (not a problem).
    pub fn reconnecting(&self, kind: Kind, what: &str, retry_in: Duration) {
        let next = unix_now() + retry_in.as_secs_f64().ceil() as u64;
        self.set(kind, State::Waiting, what);
        self.with(|i| i.status.link_mut(kind).next_attempt = Some(next))
    }

    pub fn reconnected(&self, kind: Kind) {
        self.with(|i| {
            i.status.link_mut(kind).reconnects += 1;
            i.changed = true;
        })
    }

    pub fn bytes(&self, kind: Kind, bytes_in: u64, bytes_out: u64) {
        self.with(|i| {
            let l = i.status.link_mut(kind);
            l.bytes_in += bytes_in;
            l.bytes_out += bytes_out;
        })
    }

    pub fn local_port(&self, kind: Kind, port: u16) {
        self.with(|i| i.status.link_mut(kind).local_port = port)
    }

    /// The config as loaded: never more of the token than its first 12 characters.
    pub fn config(&self, c: &crate::config::Config, problem: Option<String>) {
        self.with(|i| {
            i.status.server = c.server.to_string();
            i.status.uuid = c.uuid.map(|u| u.hyphenated().to_string());
            i.status.token = c.token.as_ref().map(|t| t.shown());
            i.status.config_problem = problem.map(|p| log::redact(&p));
            i.changed = true;
        })
    }

    /// The status to write now, if it changed or `force`.
    fn take_for_write(&self, force: bool) -> Option<Status> {
        self.with(|i| {
            (i.changed || force).then(|| {
                i.changed = false;
                i.status.updated = unix_now();
                i.status.clone()
            })
        })
    }
}

/// The state directory unless `--state-dir` says otherwise: `/var/lib/oceania-feeder` on
/// Linux, `state` beside the config file on Windows (where the installer puts it).
pub fn default_state_dir(config_path: &Path) -> PathBuf {
    if cfg!(windows) {
        config_path.with_file_name("state")
    } else {
        PathBuf::from("/var/lib/oceania-feeder")
    }
}

/// `status.json` in the state directory.
pub fn status_path(state_dir: &Path) -> PathBuf {
    state_dir.join("status.json")
}

/// Writes the status file whenever a state changes, and every [`REWRITE_EVERY`] for the byte
/// counts. A failure is logged (once a minute at most) and never stops anything.
pub async fn write_loop(shared: Shared, path: PathBuf) {
    let mut last_write = tokio::time::Instant::now();
    loop {
        let force = last_write.elapsed() >= REWRITE_EVERY;
        if let Some(s) = shared.take_for_write(force) {
            last_write = tokio::time::Instant::now();
            if let Err(e) = write_atomic(&path, &s) {
                log::problem(
                    "status-write",
                    &format!(
                        "Can't write the status file {}: {}. `oceania-feeder status` will be out of date; feeding is not affected.",
                        path.display(),
                        log::redact(&e.to_string())
                    ),
                );
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Writes the status atomically: a temporary file (mode 0640 on Unix) flushed to disk, renamed
/// over the old one, then the directory flushed. The directory is created if missing.
pub fn write_atomic(path: &Path, s: &Status) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".status.json.tmp{}", std::process::id()));
    let json = serde_json::to_vec_pretty(s).map_err(io::Error::other)?;
    let _ = fs::remove_file(&tmp);
    let r = (|| {
        let mut o = fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o640);
        }
        let mut f = o.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o640))?;
        }
        f.write_all(&json)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

pub fn read(path: &Path) -> io::Result<Status> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "in 1 second", "in 5 minutes", "now".
pub fn in_words(d: Duration) -> String {
    if d < Duration::from_millis(500) {
        "now".into()
    } else {
        format!("in {}", span(d.as_secs_f64().round().max(1.0) as u64))
    }
}

/// "1 second", "2 minutes", "3 hours", "4 days" (rounded down above a minute).
pub fn span(secs: u64) -> String {
    let (n, unit) = match secs {
        0..60 => (secs, "second"),
        60..3600 => (secs / 60, "minute"),
        3600..86400 => (secs / 3600, "hour"),
        _ => (secs / 86400, "day"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn bytes_words(n: u64) -> String {
    match n {
        0..1000 => format!("{n} bytes"),
        1000..1_000_000 => format!("{:.1} kB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.2} GB", n as f64 / 1e9),
    }
}

/// `oceania-feeder status` output.
pub fn render(s: &Status, now: u64) -> String {
    let mut out = String::new();
    let age = now.saturating_sub(s.updated);
    out.push_str(&format!(
        "oceania-feeder {} (process {}), status written {} ago.\n",
        s.version,
        s.pid,
        span(age)
    ));
    if age > STALE_AFTER {
        out.push_str(
            "This status is old: oceania-feeder is probably not running. Check that its service is started.\n",
        );
    }
    out.push_str(&format!("Server:   {}\n", s.server));
    match (&s.uuid, &s.token) {
        (Some(u), Some(t)) => out.push_str(&format!("Feeder:   {u} (token {t})\n")),
        _ => out.push_str("Feeder:   not linked to an account yet. Run `oceania-feeder link`.\n"),
    }
    if let Some(p) = &s.config_problem {
        out.push_str(&format!("Settings: {p}\n"));
    }
    for (name, l) in [("Beast", &s.beast), ("MLAT", &s.mlat)] {
        let next = match (l.state, l.next_attempt) {
            (State::Waiting, Some(at)) if at > now => {
                format!(" Next attempt in {}.", span(at - now))
            }
            (State::Waiting, Some(_)) => " Next attempt any moment now.".to_owned(),
            _ => String::new(),
        };
        out.push_str(&format!(
            "{name}:{}{}{next} (for {})\n",
            " ".repeat(9 - name.len() - 1),
            l.message,
            span(now.saturating_sub(l.since))
        ));
        out.push_str(&format!(
            "          Sent {}, received {}; {} reconnection{}. Local port 127.0.0.1:{}.\n",
            bytes_words(l.bytes_out),
            bytes_words(l.bytes_in),
            l.reconnects,
            if l.reconnects == 1 { "" } else { "s" },
            l.local_port
        ));
        if let (Some(e), Some(at), false) =
            (&l.last_error, l.last_error_at, l.state == State::Waiting)
        {
            out.push_str(&format!(
                "          Last problem, {} ago: {e}\n",
                span(now.saturating_sub(at))
            ));
        }
    }
    log::redact(&out)
}
