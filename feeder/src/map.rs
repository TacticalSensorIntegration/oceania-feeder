//! The local map on Linux: HTTP on every address at the config's `map_port`, while
//! `oceania-feeder run` is running, so a computer without a screen (a Raspberry Pi) shows its map to
//! the local network. It serves:
//!
//! - tar1090's page from [`Paths::html`] (put there by the install script),
//! - `/data/*.json` that this feeder's own readsb writes to [`Paths::data`]; while there is none (no
//!   receiver), an empty `aircraft.json` and `receiver.json`, so the page loads and says why,
//! - `/api/config`: whether this computer's receiver writes anything, for the page's banner,
//! - `/network/`: the Network view, and `/api/around/{kind}?nm=N` for it (see [`crate::around`]).
//!
//! It only reads: GET and HEAD, no cookies, nothing about the link (the token, the link flow and the
//! status file are never reachable from here), so anyone on the local network may use it.
//! The Windows tray serves the same pages with [`send`], [`data_file`] and [`safe_file`].

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};

use crate::{around, config, http::reason, log, status::unix_now};

/// Where the map's files are.
#[derive(Clone, Debug)]
pub struct Paths {
    /// tar1090's page (with `network/` inside it).
    pub html: PathBuf,
    /// Where this feeder's readsb writes `aircraft.json` and `receiver.json`.
    pub data: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Paths {
            html: PathBuf::from("/opt/oceania-feeder/map"),
            data: PathBuf::from("/run/oceania-feeder-map"),
        }
    }
}

const MAX_HEAD: usize = 8192;
const MAX_CONNECTIONS: usize = 64;
const READ_WAIT: Duration = Duration::from_secs(10);
pub(crate) const WRITE_WAIT: Duration = Duration::from_secs(60);
/// `/data` files older than this are a receiver that stopped writing.
const STALE_DATA: Duration = Duration::from_secs(60);

struct Ctx {
    paths: Paths,
    config_path: PathBuf,
    around: around::Around,
}

/// Serves the map on every address (IPv6 and IPv4 where the system allows both, else IPv4) at
/// `port`. Never returns.
pub async fn serve(port: u16, paths: &Paths, config_path: &Path, tls: &crate::tls::Tls) {
    // Installed without the map (the Docker image): nothing to serve.
    if !paths.html.join("index.html").is_file() {
        return std::future::pending().await;
    }
    let listener = loop {
        let any6 = TcpListener::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port))).await;
        match any6 {
            Ok(l) => break l,
            Err(_) => match TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await {
                Ok(l) => break l,
                Err(e) => {
                    log::problem(
                        "map:bind",
                        &format!(
                            "The local map can't listen on port {port}: {}. Another port can be set with map_port in the settings file.",
                            log::redact(&e.to_string())
                        ),
                    );
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
            },
        }
    };
    log::info(&format!(
        "The local map listens on port {port} (open http://<this computer's address>:{port}/ on the local network)."
    ));
    let ctx = Arc::new(Ctx {
        paths: paths.clone(),
        config_path: config_path.to_owned(),
        around: around::Around::new(tls.clone()),
    });
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok((s, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue; // dropped: too many at once
        };
        let ctx = ctx.clone();
        tokio::spawn(async move {
            connection(s, &ctx).await;
            drop(permit);
        });
    }
}

/// What a request asks for.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub head_only: bool,
    pub path: String,
    pub query: String,
}

/// The request line of `head`, or the status to refuse it with.
pub fn parse(head: &str) -> Result<Request, u16> {
    let line = head.split("\r\n").next().unwrap_or("");
    let mut it = line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (it.next(), it.next(), it.next(), it.next())
    else {
        return Err(400);
    };
    if !version.starts_with("HTTP/1.") {
        return Err(400);
    }
    let head_only = match method {
        "GET" => false,
        "HEAD" => true,
        _ => return Err(405),
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if !path.starts_with('/') || path.len() > 300 || query.len() > 100 {
        return Err(400);
    }
    Ok(Request {
        head_only,
        path: path.to_owned(),
        query: query.to_owned(),
    })
}

/// The values of the header `name` (lower case) in `head`.
fn header<'a>(head: &'a str, name: &str) -> Vec<&'a str> {
    head.split("\r\n")
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .collect()
}

/// Whether the page was asked for by a name of the local network: an address, `localhost`, a bare
/// computer name, or one under a local ending. A web page elsewhere can point a name of its own at
/// this computer and read what is served here (the antenna's position is in it); that name is
/// refused.
pub fn local_name(head: &str) -> bool {
    let hosts = header(head, "host");
    let host = match hosts.as_slice() {
        [] => return true, // no browser leaves it out
        [h] => h.to_ascii_lowercase(),
        _ => return false,
    };
    if let Some(v6) = host.strip_prefix('[') {
        return v6
            .split_once(']')
            .is_some_and(|(a, _)| a.parse::<Ipv6Addr>().is_ok());
    }
    let name = host.split_once(':').map_or(host.as_str(), |(n, _)| n);
    let name = name.strip_suffix('.').unwrap_or(name);
    name.parse::<Ipv4Addr>().is_ok()
        || (!name.is_empty() && !name.contains('.'))
        || [
            ".local",
            ".localdomain",
            ".lan",
            ".home",
            ".home.arpa",
            ".internal",
            ".localhost",
        ]
        .iter()
        .any(|end| name.ends_with(end))
}

/// A file under the page's folder for this path: segments of `[A-Za-z0-9._-]`, none starting with
/// a dot, nothing percent-encoded. `/` is `index.html`.
pub fn safe_file(root: &Path, path: &str) -> Option<PathBuf> {
    let rel = path.strip_prefix('/')?;
    let rel = if rel.is_empty() || rel.ends_with('/') {
        format!("{rel}index.html")
    } else {
        rel.to_owned()
    };
    let mut out = root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty()
            || seg.starts_with('.')
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        {
            return None;
        }
        out.push(seg);
    }
    Some(out)
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "geojson" | "map" => "application/json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "zst" => "application/zstd",
        "gz" => "application/gzip",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Whether readsb has written its files in the last minute.
pub fn receiver_writes(data: &Path) -> bool {
    std::fs::metadata(data.join("aircraft.json"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < STALE_DATA)
}

/// The stand-in for a `/data` file readsb hasn't written.
pub fn stand_in(name: &str) -> Option<Value> {
    match name {
        "receiver.json" => Some(json!({"version": "no receiver", "refresh": 1000, "history": 0})),
        "aircraft.json" => Some(json!({"now": unix_now(), "messages": 0, "aircraft": []})),
        _ => None,
    }
}

/// One of readsb's files, or its stand-in while readsb writes none.
pub(crate) fn data_file(data: &Path, name: &str) -> Answer {
    if name.contains('/') || !(name.ends_with(".json") || name.ends_with(".gz")) {
        return Answer::Status(404);
    }
    let Some(file) = safe_file(data, &format!("/{name}")) else {
        return Answer::Status(404);
    };
    if file.is_file() && (name != "aircraft.json" || receiver_writes(data)) {
        return Answer::File(file);
    }
    match stand_in(name) {
        Some(v) => Answer::Json(200, v, true),
        None => Answer::Status(404),
    }
}

pub(crate) enum Answer {
    /// The last: a stand-in for a file of readsb's.
    Json(u16, Value, bool),
    /// JSON passed on as it came.
    Raw(u16, Vec<u8>),
    File(PathBuf),
    Status(u16),
    Redirect(&'static str),
}

async fn route(r: &Request, head: &str, ctx: &Ctx) -> Answer {
    let p = r.path.as_str();
    if !local_name(head) {
        return json_err(
            403,
            "Open the map by this computer's address or its name on the local network.",
        );
    }
    if let Some(kind) = around::Kind::from_path(p) {
        // Only the page itself: another site can't add this header, and would use up the feeder's
        // allowance on the server.
        if header(head, "x-feeder") != ["1"] {
            return Answer::Status(403);
        }
        let Some(nm) = around::radius(&r.query) else {
            return Answer::Status(400);
        };
        let cfg = match config::load_or_default(&ctx.config_path) {
            Ok(c) => c,
            Err(_) => return json_err(409, "The settings file can't be read."),
        };
        return match ctx.around.get(&cfg, kind, nm).await {
            Ok(v) => Answer::Json(200, v, false),
            Err((s, words)) => json_err(s, words),
        };
    }
    if p == "/api/config" {
        let writes = receiver_writes(&ctx.paths.data);
        return Answer::Json(
            200,
            json!({
                "dongle": if writes { "ok" } else { "missing" },
                "dongle_help": "Check the dongle."
            }),
            false,
        );
    }
    if p == "/network" {
        return Answer::Redirect("/network/");
    }
    if let Some(name) = p.strip_prefix("/data/") {
        return data_file(&ctx.paths.data, name);
    }
    if p.starts_with("/api/") {
        return Answer::Status(404);
    }
    match safe_file(&ctx.paths.html, p) {
        Some(f) if f.is_file() => Answer::File(f),
        _ => Answer::Status(404),
    }
}

pub(crate) fn json_err(status: u16, words: &str) -> Answer {
    Answer::Json(status, json!({ "error": words }), false)
}

const COMMON: &str = "X-Content-Type-Options: nosniff\r\nConnection: close\r\n";

async fn connection(mut s: TcpStream, ctx: &Ctx) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let got = timeout(READ_WAIT, async {
        loop {
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Some(p);
            }
            if buf.len() > MAX_HEAD {
                return None;
            }
            match s.read(&mut chunk).await {
                Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                _ => return None,
            }
        }
    })
    .await;
    let head = match got {
        Ok(Some(end)) => std::str::from_utf8(&buf[..end]).map_err(|_| 400),
        _ => return,
    };
    let req = head.and_then(parse);
    let (answer, head_only) = match req {
        Ok(r) => (route(&r, head.unwrap_or(""), ctx).await, r.head_only),
        Err(st) => (Answer::Status(st), false),
    };
    let _ = timeout(WRITE_WAIT, send(&mut s, answer, head_only)).await;
    let _ = s.shutdown().await;
}

pub(crate) async fn send(s: &mut TcpStream, a: Answer, head_only: bool) -> std::io::Result<()> {
    match a {
        Answer::Json(status, v, stand) => {
            let extra = if stand {
                "X-Feeder-Stand-In: 1\r\n"
            } else {
                ""
            };
            send_json(s, status, v.to_string().as_bytes(), extra, head_only).await
        }
        Answer::Raw(status, body) => send_json(s, status, &body, "", head_only).await,
        Answer::Status(status) => send_status(s, status).await,
        Answer::Redirect(to) => {
            let head = format!(
                "HTTP/1.1 301 Moved Permanently\r\nLocation: {to}\r\nContent-Length: 0\r\n{COMMON}\r\n"
            );
            s.write_all(head.as_bytes()).await
        }
        Answer::File(path) => {
            let Ok(mut f) = tokio::fs::File::open(&path).await else {
                return send_status(s, 404).await;
            };
            let len = f.metadata().await.map(|m| m.len()).unwrap_or(0);
            // The receiver's data changes every second; the page's files are revalidated.
            let cache = if path.extension().is_some_and(|e| e == "json") {
                "no-store"
            } else {
                "no-cache"
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {len}\r\nCache-Control: {cache}\r\n{COMMON}\r\n",
                content_type(&path)
            );
            s.write_all(head.as_bytes()).await?;
            if !head_only {
                let mut limited = (&mut f).take(len);
                tokio::io::copy(&mut limited, s).await?;
            }
            Ok(())
        }
    }
}

async fn send_json(
    s: &mut TcpStream,
    status: u16,
    body: &[u8],
    extra: &str,
    head_only: bool,
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\n{extra}{COMMON}\r\n",
        reason(status),
        body.len()
    );
    s.write_all(head.as_bytes()).await?;
    if !head_only {
        s.write_all(body).await?;
    }
    Ok(())
}

async fn send_status(s: &mut TcpStream, status: u16) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Length: 0\r\n{COMMON}\r\n",
        reason(status)
    );
    s.write_all(head.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_get_and_head_of_plain_paths() {
        assert_eq!(parse("GET / HTTP/1.1").unwrap().path, "/");
        assert!(parse("HEAD /x HTTP/1.0").unwrap().head_only);
        assert_eq!(parse("POST /api/link/start HTTP/1.1"), Err(405));
        assert_eq!(parse("GET x HTTP/1.1"), Err(400));
        assert_eq!(parse("GET / HTTP/2"), Err(400));
        let r = parse("GET /api/around/ships?nm=50 HTTP/1.1").unwrap();
        assert_eq!(
            (r.path.as_str(), r.query.as_str()),
            ("/api/around/ships", "nm=50")
        );
    }

    #[test]
    fn only_local_names_are_served() {
        let ok = |h: &str| local_name(&format!("GET / HTTP/1.1\r\nHost: {h}\r\nA: b"));
        for h in [
            "192.0.2.5:8504",
            "[fe80::1]:8504",
            "[::1]",
            "localhost:8504",
            "raspberrypi:8504",
            "RaspberryPi.local:8504",
            "pi.home.arpa",
            "pi.lan.",
        ] {
            assert!(ok(h), "{h}");
        }
        for h in [
            "evil.example:8504",
            "192.0.2.5.evil.example",
            "a.localx",
            "",
            "[x]:1",
            ":8504",
        ] {
            assert!(!ok(h), "{h}");
        }
        assert!(!local_name(
            "GET / HTTP/1.1\r\nHost: pi\r\nhost: evil.example"
        ));
        assert!(local_name("GET / HTTP/1.0"));
    }

    #[test]
    fn files_stay_inside_the_page_folder() {
        let root = Path::new("/srv/map");
        assert_eq!(safe_file(root, "/"), Some(root.join("index.html")));
        assert_eq!(
            safe_file(root, "/network/"),
            Some(root.join("network/index.html"))
        );
        assert_eq!(
            safe_file(root, "/libs/ol.js"),
            Some(root.join("libs/ol.js"))
        );
        for bad in [
            "/../etc/passwd",
            "/a/../../x",
            "/.hidden",
            "/a//b",
            "/%2e%2e/x",
            "/a\\b",
            "x",
        ] {
            assert_eq!(safe_file(root, bad), None, "{bad}");
        }
    }

    #[test]
    fn stand_ins_only_for_the_two_files_the_page_needs() {
        assert!(stand_in("aircraft.json").unwrap()["aircraft"].is_array());
        assert_eq!(stand_in("receiver.json").unwrap()["version"], "no receiver");
        assert!(stand_in("stats.json").is_none());
    }
}
