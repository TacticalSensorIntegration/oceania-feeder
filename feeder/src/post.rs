//! Posts what a receiver heard to the feed server, for `ais`, `drones` and `rid`.
//!
//! The settings are read again before each post, so linking again takes effect without a restart:
//! nothing goes out under the old feeder's token. What a refused, busy or unreachable server
//! didn't take waits in its queue (bounded, the newest kept).
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    config::{self, Config, Token},
    log,
    tls::Tls,
};

/// What waits to be posted.
pub trait Queue {
    type Item;
    /// The oldest items that fit in one post (at least one, if any wait).
    fn take(&self) -> Vec<Self::Item>;
    fn put_back(&self, items: Vec<Self::Item>);
    fn waiting(&self) -> bool;
}

/// Where the posts go, and how.
pub struct Post<Q: Queue> {
    /// The name its log lines start with.
    pub name: &'static str,
    /// What is counted: "sentences", "detections".
    pub what: &'static str,
    pub path: &'static str,
    pub content_type: &'static str,
    pub queue: Q,
    pub body: fn(&[Q::Item]) -> String,
    /// Logs the count each time it passes a multiple of this.
    pub count_every: u64,
    pub timing: Timing,
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub every: Duration,
    /// Between posts while more waits (the server takes one a second).
    pub more: Duration,
    /// After a token was refused, unless the settings change.
    pub refused: Duration,
    pub busy: Duration,
    pub failed: Duration,
}

impl Timing {
    pub const fn every(every: Duration) -> Timing {
        Timing {
            every,
            more: Duration::from_millis(1100),
            refused: Duration::from_secs(300),
            busy: Duration::from_secs(5),
            failed: Duration::from_secs(30),
        }
    }
}

/// Waits until this receiver is linked, reading the settings every 15 seconds, so a service
/// started before linking needs no restart. Blocks: for before the runtime starts.
pub fn wait_for_link(config_path: &Path, name: &str) {
    loop {
        match config::load(config_path) {
            Ok(c) if c.token.is_some() => return,
            Ok(_) | Err(config::ConfigError::Missing(_)) => log::problem(
                name,
                &format!(
                    "{name}: this receiver isn't linked yet; waiting for `oceania-feeder link`"
                ),
            ),
            Err(e) => log::problem(name, &format!("{name}: {e}")),
        }
        std::thread::sleep(Duration::from_secs(15));
    }
}

/// Posts for as long as the process runs.
pub async fn run<Q: Queue>(config_path: PathBuf, tls: Tls, p: Post<Q>) {
    let name = p.name;
    let client = match reqwest::Client::builder()
        .use_preconfigured_tls((*tls.client_config()).clone())
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .user_agent(crate::USER_AGENT)
        .build()
    {
        Ok(c) => c,
        Err(_) => {
            log::info(&format!("{name}: no HTTP client"));
            return;
        }
    };
    let mut cfg: Option<Config> = None;
    let mut refused: Option<(Token, tokio::time::Instant)> = None;
    let mut wait = p.timing.every;
    let mut posted: u64 = 0;
    loop {
        tokio::time::sleep(wait).await;
        wait = p.timing.every;
        if !p.queue.waiting() {
            continue;
        }
        match config::load(&config_path) {
            Ok(c) => cfg = Some(c),
            // unlinked by hand: stop. Unreadable (being written): go on with what was read before
            Err(config::ConfigError::Missing(_)) => cfg = None,
            Err(e) => log::problem(&format!("{name}:config"), &format!("{name}: {e}")),
        }
        let Some((server, token)) = cfg
            .as_ref()
            .and_then(|c| Some((c.server.clone(), c.token.clone()?)))
        else {
            log::problem(
                &format!("{name}:link"),
                &format!("{name}: this receiver isn't linked; waiting for `oceania-feeder link`"),
            );
            continue;
        };
        if let Some((t, until)) = &refused {
            if *t == token && tokio::time::Instant::now() < *until {
                continue;
            }
            refused = None;
        }
        let items = p.queue.take();
        if items.is_empty() {
            continue;
        }
        if p.queue.waiting() {
            wait = p.timing.more;
        }
        let n = items.len() as u64;
        let res = client
            .post(format!("https://{server}{}", p.path))
            .bearer_auth(token.expose())
            .header(reqwest::header::CONTENT_TYPE, p.content_type)
            .body((p.body)(&items))
            .send()
            .await;
        match res.map(|r| r.status().as_u16()) {
            Ok(200) => {
                posted += n;
                if posted == n || posted % p.count_every < n {
                    log::info(&format!("{name}: {posted} {} sent so far", p.what));
                }
            }
            Ok(401) => {
                p.queue.put_back(items);
                log::problem(
                    &format!("{name}:401"),
                    &format!("{name}: the server refused this receiver's token (link it again)"),
                );
                refused = Some((token, tokio::time::Instant::now() + p.timing.refused));
            }
            Ok(429) => {
                p.queue.put_back(items);
                wait = p.timing.busy;
            }
            Ok(code) => {
                log::problem(
                    &format!("{name}:{code}"),
                    &format!("{name}: the server answered {code}"),
                );
                // a post it can't use would be refused again
                if code >= 500 {
                    p.queue.put_back(items);
                }
                wait = p.timing.failed;
            }
            Err(_) => {
                log::problem(
                    &format!("{name}:unreachable"),
                    &format!("{name}: the server can't be reached; trying again"),
                );
                p.queue.put_back(items);
                wait = p.timing.failed;
            }
        }
    }
}
