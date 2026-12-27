//! The network around this feeder, for the local map's Network view: `GET /api/around/{kind}?nm=N`
//! on the local map (Linux) or the link endpoint (Windows: 127.0.0.1 only, the tray passes the
//! page's requests on) asks the server's `GET /feed/around/{kind}?nm=N` with this feeder's token.
//! The server centres it on the location set on the website, so nothing here knows or stores a
//! position, and the token never reaches the page. The server is asked at most once per kind and
//! radius every [`KEEP`], however often the page asks, and the page never waits long ([`Around`]).

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::{config::Config, tls::Tls};

pub const DEFAULT_NM: u32 = 100;
/// The radii the page offers, the only ones asked for: any other number would be one more
/// request to the server, against this feeder's allowance.
pub const RADII: [u32; 5] = [25, 50, 100, 150, 250];
/// How long an answer is reused.
pub const KEEP: Duration = Duration::from_secs(2);
/// An answer older than this is not shown.
pub const STALE: Duration = Duration::from_secs(30);
/// How long a first request waits for the server before "loading".
pub const FIRST_WAIT: Duration = Duration::from_millis(1500);
/// The largest answer taken from the server.
pub const MAX_ANSWER: usize = 8 * 1024 * 1024;

/// A refusal for the page: the status and what to say.
pub type Refusal = (u16, &'static str);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Aircraft,
    Ships,
    Drones,
}

impl Kind {
    /// From the local path: `/api/around/aircraft` and so on.
    pub fn from_path(path: &str) -> Option<Kind> {
        match path.strip_prefix("/api/around/")? {
            "aircraft" => Some(Kind::Aircraft),
            "ships" => Some(Kind::Ships),
            "drones" => Some(Kind::Drones),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Aircraft => "aircraft",
            Kind::Ships => "ships",
            Kind::Drones => "drones",
        }
    }
}

/// `nm=N` (one of [`RADII`]) or nothing; anything else is refused.
pub fn radius(query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(DEFAULT_NM);
    }
    let v = query.strip_prefix("nm=")?;
    if v.is_empty() || v.len() > 3 || !v.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u32 = v.parse().ok()?;
    RADII.contains(&n).then_some(n)
}

/// What the server's status means for the page.
pub fn refusal(status: u16) -> Refusal {
    match status {
        401 => (403, "Feeder not linked: link it again."),
        403 => (403, "Not available until this feeder sends data."),
        409 => (409, "Set this feeder's location on oceania.watch."),
        429 => (429, "Busy."),
        _ => (502, "Server unavailable."),
    }
}

/// The answers for one kind and radius: the newest, and whether one is being fetched.
#[derive(Default)]
struct Entry {
    got: Option<(Instant, Result<Value, Refusal>)>,
    fetching: bool,
}

struct Inner {
    tls: Tls,
    client: Mutex<Option<reqwest::Client>>,
    entries: Mutex<HashMap<(Kind, u32), Entry>>,
}

/// Answers at once: the tray serves one request at a time, so a slow server must never hold the
/// map up. The newest answer is given while it is under [`STALE`] old, and a fresh one fetched
/// in the background once it is over [`KEEP`]; with none yet, the page is told to wait.
#[derive(Clone)]
pub struct Around(std::sync::Arc<Inner>);

impl Around {
    pub fn new(tls: Tls) -> Around {
        Around(std::sync::Arc::new(Inner {
            tls,
            client: Mutex::new(None),
            entries: Mutex::new(HashMap::new()),
        }))
    }

    fn client(&self) -> Option<reqwest::Client> {
        let mut c = self.0.client.lock().unwrap_or_else(|e| e.into_inner());
        if c.is_none() {
            *c = reqwest::Client::builder()
                .use_preconfigured_tls((*self.0.tls.client_config()).clone())
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .user_agent(crate::USER_AGENT)
                .build()
                .ok();
        }
        c.clone()
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<(Kind, u32), Entry>> {
        self.0.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The newest answer for this kind and radius, or why not; never waits long.
    pub async fn get(&self, cfg: &Config, kind: Kind, nm: u32) -> Result<Value, Refusal> {
        let Some(token) = cfg.token.as_ref().map(|t| t.expose().to_owned()) else {
            return Err((409, "Feeder not linked."));
        };
        let key = (kind, nm);
        {
            let mut e = self.entries();
            // what is too old to show isn't kept
            e.retain(|_, x| x.fetching || matches!(&x.got, Some((at, _)) if at.elapsed() < STALE));
            let entry = e.entry(key).or_default();
            let fresh = matches!(&entry.got, Some((at, _)) if at.elapsed() < KEEP);
            if !fresh && !entry.fetching {
                entry.fetching = true;
                let me = self.clone();
                let url = format!("https://{}/feed/around/{}?nm={nm}", cfg.server, kind.name());
                tokio::spawn(async move {
                    let r = me.fetch(&url, &token).await;
                    let mut e = me.entries();
                    let entry = e.entry(key).or_default();
                    entry.fetching = false;
                    // a refusal replaces an answer only once the answer is too old to show
                    let keep_old = r.is_err()
                        && matches!(&entry.got, Some((at, Ok(_))) if at.elapsed() < STALE);
                    if !keep_old {
                        entry.got = Some((Instant::now(), r));
                    }
                });
            }
        }
        let waited = Instant::now();
        loop {
            {
                let e = self.entries();
                if let Some(Entry {
                    got: Some((at, r)), ..
                }) = e.get(&key)
                    && at.elapsed() < STALE
                {
                    return r.clone();
                }
            }
            if waited.elapsed() >= FIRST_WAIT {
                return Err((503, "Loading..."));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn fetch(&self, url: &str, token: &str) -> Result<Value, Refusal> {
        let client = self.client().ok_or((502, "no HTTP client"))?;
        let mut res = client
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| refusal(0))?;
        let status = res.status().as_u16();
        if status != 200 {
            return Err(refusal(status));
        }
        if res
            .content_length()
            .is_some_and(|n| n as usize > MAX_ANSWER)
        {
            return Err(refusal(0));
        }
        let mut bytes = Vec::new();
        while let Some(part) = res.chunk().await.map_err(|_| refusal(0))? {
            if bytes.len() + part.len() > MAX_ANSWER {
                return Err(refusal(0));
            }
            bytes.extend_from_slice(&part);
        }
        let v: Value = serde_json::from_slice(&bytes).map_err(|_| refusal(0))?;
        if !v.is_object() {
            return Err(refusal(0));
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paths_and_radius_are_checked() {
        assert_eq!(Kind::from_path("/api/around/ships"), Some(Kind::Ships));
        assert_eq!(
            Kind::from_path("/api/around/aircraft"),
            Some(Kind::Aircraft)
        );
        assert_eq!(Kind::from_path("/api/around/drones"), Some(Kind::Drones));
        assert_eq!(Kind::from_path("/api/around/boats"), None);
        assert_eq!(Kind::from_path("/api/around/ships/x"), None);
        assert_eq!(radius(""), Some(100));
        assert_eq!(radius("nm=250"), Some(250));
        for bad in [
            "nm=0",
            "nm=99",
            "nm=251",
            "nm=",
            "x=1",
            "nm=10&y=2",
            "nm=1e2",
        ] {
            assert_eq!(radius(bad), None, "{bad}");
        }
    }

    #[test]
    fn every_refusal_says_what_to_do_and_never_echoes_the_server() {
        assert_eq!(refusal(401).0, 403);
        assert!(refusal(403).1.contains("sends data"));
        assert!(refusal(409).1.contains("location"));
        assert_eq!(refusal(500).0, 502);
        assert_eq!(refusal(0).0, 502);
    }
}
