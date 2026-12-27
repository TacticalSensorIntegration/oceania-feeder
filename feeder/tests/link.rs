//! `oceania-feeder link` against a local TLS JSON server shaped like the portal's link_flow.rs:
//! `POST /api/link/start` → `{device_code, user_code, verification_uri,
//! verification_uri_complete, expires_in, interval}`; `POST /api/link/poll` → 400 `{"error":
//! "authorization_pending" | "slow_down" (with `interval`) | "expired_token" | "access_denied"}`
//! or 200 `{feeder_uuid, feeder_token, feeder_name}`.

mod common;

use std::{
    future::{Future, pending},
    path::PathBuf,
    time::{Duration, Instant},
};

use common::*;
use oceania_feeder::{
    config,
    link::{self, Args, Recorded},
};
use serde_json::json;

const NEW_UUID: &str = "11111111-2222-4333-8444-555555555555";
const NEW_TOKEN: &str = "adsbfeed_NEWlinkedTOKENxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
const DEVICE: &str = "dEvIcEcOdE-secret_0123456789abcdefghijklmnopq";

fn started(user_code: &str, interval: u64) -> serde_json::Value {
    started_with(DEVICE, user_code, interval)
}

fn started_with(device: &str, user_code: &str, interval: u64) -> serde_json::Value {
    json!({
        "device_code": device,
        "user_code": user_code,
        "verification_uri": "https://my.localhost/link",
        "verification_uri_complete": format!("https://my.localhost/link?code={user_code}"),
        "expires_in": 3600,
        "interval": interval,
    })
}

fn pending_poll(interval: u64) -> serde_json::Value {
    json!({"error": "authorization_pending", "interval": interval})
}

fn collected(uuid: &str) -> serde_json::Value {
    json!({"feeder_uuid": uuid, "feeder_token": NEW_TOKEN, "feeder_name": "Linux feeder 2"})
}

/// Short enough for tests: the server's `interval` 0 means 50 ms.
fn timing() -> link::Timing {
    link::Timing {
        min_interval: Duration::from_millis(50),
        code_grace: Duration::from_millis(100),
        reminder_every: Duration::from_secs(600),
    }
}

fn args(path: PathBuf, server: &str) -> Args {
    Args {
        config_path: path,
        server: Some(server.to_owned()),
        replace: false,
        config_group: None,
        timing: timing(),
    }
}

async fn api() -> (Pki, ApiServer) {
    let pki = Pki::new("test CA");
    let api = ApiServer::start(pki.acceptor(&["localhost"])).await;
    (pki, api)
}

fn never() -> impl Future<Output = ()> {
    pending()
}

/// Links with the settings file at `path`: nobody stops it, and what it says is dropped.
async fn link_quietly(
    pki: &Pki,
    api: &ApiServer,
    path: PathBuf,
) -> Result<link::Outcome, link::LinkError> {
    link::link(
        args(path, &api.server_name()),
        &pki.tls(),
        &mut Recorded::default(),
        never(),
    )
    .await
}

fn assert_private(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "config mode {mode:o}");
    }
    assert_no_leftovers(path);
}

fn assert_no_leftovers(path: &std::path::Path) {
    let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("tmp"))
        .collect();
    assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
}

/// Said for any code given up, expired or withdrawn alike.
const EXPIRED: &str = "The code expired (or was withdrawn) before it was used; here is a new one.";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prints_the_link_and_code_then_writes_the_config_privately() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    // An earlier config with a custom port: the port survives the link.
    let old = config::Config {
        beast_port: 31000,
        ..Default::default()
    };
    config::save(&path, &old).unwrap();
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(400, pending_poll(1));
    api.reply(200, collected(NEW_UUID));
    let mut out = Recorded::default();
    let done = link::link(
        args(path.clone(), &api.server_name()),
        &pki.tls(),
        &mut out,
        never(),
    )
    .await
    .unwrap();
    assert_eq!(done.feeder_uuid.to_string(), NEW_UUID);
    assert!(!done.replaced);

    let reqs = api.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0].path, "/api/link/start");
    let kind = if cfg!(windows) { "windows" } else { "linux" };
    assert_eq!(
        reqs[0].body,
        json!({"feeder_kind": kind, "software": format!("oceania-feeder {}", env!("CARGO_PKG_VERSION"))})
    );
    for r in &reqs[1..] {
        assert_eq!(r.path, "/api/link/poll");
        assert_eq!(r.body, json!({"device_code": DEVICE}));
    }
    assert!(
        reqs.iter()
            .all(|r| r.user_agent.as_deref() == Some(oceania_feeder::USER_AGENT))
    );

    let said = out.said.join("\n");
    assert!(
        out.said
            .iter()
            .any(|l| l == "Open: https://my.localhost/link?code=BCDF-GHJK"),
        "{said}"
    );
    assert!(
        out.said
            .iter()
            .any(|l| l == "Or go to https://my.localhost/link and enter: BCDF-GHJK"),
        "{said}"
    );
    assert!(said.contains(NEW_UUID), "{said}");
    assert!(said.contains("Linux feeder 2"), "{said}");
    assert!(
        !said.contains(DEVICE),
        "the device code is a secret: {said}"
    );
    assert!(!said.contains(&NEW_TOKEN[9..]), "{said}");

    let c = config::load(&path).unwrap();
    assert_eq!(c.token.unwrap().expose(), NEW_TOKEN);
    assert_eq!(c.uuid.unwrap().to_string(), NEW_UUID);
    assert_eq!(c.server.to_string(), api.server_name());
    assert_eq!(c.beast_port, 31000);
    assert_private(&path);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn honours_interval_and_slow_down() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(400, json!({"error": "slow_down", "interval": 3}));
    api.reply(400, pending_poll(1));
    api.reply(200, collected(NEW_UUID));
    let started_at = Instant::now();
    link_quietly(&pki, &api, path).await.unwrap();
    let r = api.requests();
    assert_eq!(r.len(), 4);
    let gap = |i: usize| r[i].at - r[i - 1].at;
    assert!(
        gap(1) >= Duration::from_secs(1),
        "first poll after the interval: {:?}",
        gap(1)
    );
    assert!(
        gap(2) >= Duration::from_secs(3),
        "slow_down's interval: {:?}",
        gap(2)
    );
    assert!(gap(3) >= Duration::from_secs(1), "{:?}", gap(3));
    assert!(
        gap(3) < Duration::from_secs(3),
        "back to the given interval: {:?}",
        gap(3)
    );
    assert!(started_at.elapsed() < Duration::from_secs(20));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_code_is_replaced_by_a_new_one() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(400, json!({"error": "expired_token"}));
    api.reply(200, started_with("second-device-code", "LMNP-QRST", 1));
    api.reply(200, collected(NEW_UUID));
    let mut out = Recorded::default();
    link::link(
        args(path.clone(), &api.server_name()),
        &pki.tls(),
        &mut out,
        never(),
    )
    .await
    .unwrap();
    let r = api.requests();
    let paths: Vec<_> = r.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/api/link/start",
            "/api/link/poll",
            "/api/link/start",
            "/api/link/poll"
        ]
    );
    assert_eq!(r[3].body, json!({"device_code": "second-device-code"}));
    let said = out.said.join("\n");
    assert!(said.contains("expired"), "says so: {said}");
    assert!(
        out.said
            .iter()
            .any(|l| l == "Or go to https://my.localhost/link and enter: LMNP-QRST"),
        "{said}"
    );
    assert!(config::load(&path).unwrap().token.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deny_stops_plainly_and_changes_nothing() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config_file(dir.path(), &api.server_name(), Some(TOKEN));
    let before = std::fs::read(&path).unwrap();
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(400, json!({"error": "access_denied"}));
    let e = link_quietly(&pki, &api, path.clone()).await.unwrap_err();
    let e = e.to_string();
    assert!(
        e.contains("Deny") && e.contains("Nothing was changed"),
        "{e}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(api.requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_poll_error_is_fatal() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(400, json!({"error": "invalid_grant\u{1b}[31m"}));
    let e = link_quietly(&pki, &api, path.clone())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("invalid_grant") && e.contains("Nothing was changed"),
        "{e}"
    );
    assert!(!e.contains('\u{1b}'), "{e:?}");
    assert_eq!(api.requests().len(), 2, "no further polls");
    assert!(!path.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replace_sends_the_current_uuid_and_keeps_the_feeder() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config_file(dir.path(), &api.server_name(), Some(TOKEN));
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(200, collected(UUID));
    let mut a = args(path.clone(), &api.server_name());
    a.replace = true;
    let done = link::link(a, &pki.tls(), &mut Recorded::default(), never())
        .await
        .unwrap();
    assert!(done.replaced);
    assert_eq!(api.requests()[0].body["replace_uuid"], UUID);
    let c = config::load(&path).unwrap();
    assert_eq!(c.uuid.unwrap().to_string(), UUID);
    assert_eq!(c.token.unwrap().expose(), NEW_TOKEN);
    assert_private(&path);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_replace_a_linked_computer_is_told_how_to_keep_its_feeder() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config_file(dir.path(), &api.server_name(), Some(TOKEN));
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(200, collected(NEW_UUID));
    let mut out = Recorded::default();
    link::link(
        args(path, &api.server_name()),
        &pki.tls(),
        &mut out,
        never(),
    )
    .await
    .unwrap();
    assert!(api.requests()[0].body.get("replace_uuid").is_none());
    let said = out.said.join("\n");
    assert!(said.contains(UUID) && said.contains("--replace"), "{said}");
}

/// `--replace` with no usable feeder (no file, a file that doesn't parse, a bad token) links as
/// a new feeder instead of refusing, so `install.sh --link` can't loop on a damaged file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replace_without_a_usable_feeder_links_as_a_new_one() {
    let damaged = [
        None,
        Some(format!(
            "server = \"x\"\ntoken = \"{TOKEN}\"\nuuid = \"{UUID}\"\nbeast_port = [oops\n"
        )),
        Some(format!("token = \"short\"\nuuid = \"{UUID}\"\n")),
    ];
    for content in damaged {
        let (pki, api) = api().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("feeder.toml");
        if let Some(c) = &content {
            std::fs::write(&path, c).unwrap();
        }
        api.reply(200, started("BCDF-GHJK", 1));
        api.reply(200, collected(NEW_UUID));
        let mut a = args(path.clone(), &api.server_name());
        a.replace = true;
        let mut out = Recorded::default();
        let done = link::link(a, &pki.tls(), &mut out, never())
            .await
            .unwrap_or_else(|e| panic!("{content:?}: {e}"));
        let said = out.said.join("\n");
        assert!(
            said.contains(
                "The settings file has no usable feeder; linking as a new feeder instead."
            ),
            "{content:?}: {said}"
        );
        assert!(!done.replaced);
        assert!(api.requests()[0].body.get("replace_uuid").is_none());
        let c = config::load(&path).unwrap();
        assert_eq!(c.uuid.unwrap().to_string(), NEW_UUID);
        assert_eq!(c.token.unwrap().expose(), NEW_TOKEN);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_while_waiting_leaves_the_config_alone() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config_file(dir.path(), &api.server_name(), Some(TOKEN));
    let before = std::fs::read(&path).unwrap();
    api.reply(200, started("BCDF-GHJK", 1));
    for _ in 0..20 {
        api.reply(400, pending_poll(1));
    }
    let watch = api.clone();
    let stop = async move {
        wait_until(10, "the first poll", || watch.requests().len() >= 2).await;
    };
    let started_at = Instant::now();
    let e = link::link(
        args(path.clone(), &api.server_name()),
        &pki.tls(),
        &mut Recorded::default(),
        stop,
    )
    .await
    .unwrap_err();
    assert!(started_at.elapsed() < Duration::from_secs(5));
    assert!(
        e.to_string().contains("Stopped") && e.to_string().contains("Nothing was changed"),
        "{e}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_no_leftovers(&path);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_after_on_start_is_honoured() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    api.reply_with(
        429,
        vec![("retry-after", "2".into())],
        json!({"error": "too many requests"}),
    );
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(200, collected(NEW_UUID));
    let mut out = Recorded::default();
    link::link(
        args(path, &api.server_name()),
        &pki.tls(),
        &mut out,
        never(),
    )
    .await
    .unwrap();
    let r = api.requests();
    assert_eq!(r.len(), 3);
    assert!(
        r[1].at - r[0].at >= Duration::from_secs(2),
        "{:?}",
        r[1].at - r[0].at
    );
    assert!(out.said.join("\n").contains("wait"), "{:?}", out.said);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_retry_after_is_reported_not_waited() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    api.reply_with(
        429,
        vec![("retry-after", "900".into())],
        json!({"error": "too many requests"}),
    );
    let e = link_quietly(&pki, &api, path.clone()).await.unwrap_err();
    assert!(e.to_string().contains("15 minutes"), "{e}");
    assert!(!path.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_verified_tls_is_used() {
    let pki = Pki::new("test CA");
    let other = Pki::new("someone else's CA");
    let api = ApiServer::start(other.acceptor(&["localhost"])).await;
    let dir = tempfile::tempdir().unwrap();
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("identity"), "{e}");
    assert!(api.requests().is_empty());
    wait_until(5, "the server saw the refused handshake", || {
        api.state.lock().unwrap().tls_failures >= 1
    })
    .await;

    // Wrong name, trusted CA.
    let api = ApiServer::start(pki.acceptor(&["feed.example.net"])).await;
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("identity"), "{e}");
    assert!(api.requests().is_empty());

    // Never plain http.
    let e = link::link(
        args(dir.path().join("feeder.toml"), "http://localhost:9"),
        &pki.tls(),
        &mut Recorded::default(),
        never(),
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("--server"), "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirects_are_not_followed() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.reply_with(
        307,
        vec![(
            "location",
            format!("https://{}/elsewhere", api.server_name()),
        )],
        json!({}),
    );
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("307"), "{e}");
    assert_eq!(api.requests().len(), 1);
}

/// Links the server sends are shown only if they are https://<the server's parent domain or a
/// subdomain>/link, plainly; the full link is built here, never taken from the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_links_on_the_servers_domain_are_shown() {
    let bad = [
        "http://my.localhost/link",
        "https://evil.example/link",
        "https://my.localhost@evil.example/link",
        "https://user@my.localhost/link",
        "https://my.localhost:8443/link",
        "https://my.localhost/link?next=https://evil.example",
        "https://my.localhost/elsewhere",
        "https://my.localhost/link#x",
        "https://my.localhost.evil.example/link",
        "https://evillocalhost/link",
        "https://my.localhost/link\u{202e}knil",
        "https://127.0.0.1/link",
    ];
    for uri in bad {
        let (pki, api) = api().await;
        let dir = tempfile::tempdir().unwrap();
        let mut s = started("BCDF-GHJK", 1);
        s["verification_uri"] = json!(uri);
        s["verification_uri_complete"] = json!(format!("{uri}?code=BCDF-GHJK"));
        api.reply(200, s);
        let mut out = Recorded::default();
        let e = link::link(
            args(dir.path().join("feeder.toml"), &api.server_name()),
            &pki.tls(),
            &mut out,
            never(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("The server sent a link that isn't on localhost; not showing it."),
            "{uri}: {e}"
        );
        let said = out.said.join("\n");
        assert!(
            !said.contains("Open:") && !said.contains("evil"),
            "{uri}: {said}"
        );
        assert_eq!(api.requests().len(), 1, "{uri}: no polling");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_full_link_is_built_here_not_taken_from_the_server() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let mut s = started("BCDF-GHJK", 1);
    s["verification_uri_complete"] = json!("https://evil.example/x");
    api.reply(200, s);
    api.reply(400, json!({"error": "access_denied"}));
    let mut out = Recorded::default();
    let _ = link::link(
        args(dir.path().join("feeder.toml"), &api.server_name()),
        &pki.tls(),
        &mut out,
        never(),
    )
    .await;
    let said = out.said.join("\n");
    assert!(
        out.said
            .iter()
            .any(|l| l == "Open: https://my.localhost/link?code=BCDF-GHJK"),
        "{said}"
    );
    assert!(!said.contains("evil"), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_code_outside_a_z_0_9_dash_is_refused() {
    for code in [
        "bcdf-ghjk",
        "BCDF GHJK",
        "BCDF_GHJK",
        "BCDF-GHJ\u{200b}K",
        "",
    ] {
        let (pki, api) = api().await;
        let dir = tempfile::tempdir().unwrap();
        api.reply(200, started(code, 1));
        let mut out = Recorded::default();
        let e = link::link(
            args(dir.path().join("feeder.toml"), &api.server_name()),
            &pki.tls(),
            &mut out,
            never(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(e.contains("couldn't be read"), "{code:?}: {e}");
        assert!(!out.said.join("\n").contains("Open:"), "{code:?}");
    }
}

/// The parent domain of a three-label feed host: feed.example.net → example.net.
#[test]
fn link_domains() {
    let ok = |server: &str, uri: &str| link::check_link(&server.parse().unwrap(), uri).is_ok();
    assert!(ok("feed.oceania.watch", "https://my.oceania.watch/link"));
    assert!(ok("feed.oceania.watch", "https://oceania.watch/link"));
    assert!(ok(
        "feed.oceania.watch:8443",
        "https://MY.oceania.watch/link"
    ));
    assert!(!ok(
        "feed.oceania.watch",
        "https://my.oceania.watch.evil/link"
    ));
    assert!(!ok("feed.oceania.watch", "https://xoceania.watch/link"));
    assert!(!ok("feed.oceania.watch", "https://watch/link"));
    assert!(ok("oceania.watch", "https://my.oceania.watch/link"));
    let e = link::check_link(
        &"feed.oceania.watch".parse().unwrap(),
        "https://evil.example/link",
    )
    .unwrap_err();
    assert_eq!(
        e.to_string(),
        "The server sent a link that isn't on oceania.watch; not showing it."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloudflare_block_is_explained() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.state.lock().unwrap().replies.push_back((
        403,
        vec![("server", "cloudflare".into()), ("cf-ray", "1-SYD".into())],
        "<html>Sorry, you have been blocked</html>".into(),
    ));
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("country or network rule"), "{e}");
    assert!(!e.to_string().contains('<'));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_config_group_fails_before_anything_is_sent() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let mut a = args(dir.path().join("feeder.toml"), &api.server_name());
    a.config_group = Some("no-such-group-xyz".into());
    let Err(e) = link::link(a, &pki.tls(), &mut Recorded::default(), never()).await else {
        panic!("a bad group must be refused");
    };
    assert!(e.to_string().contains("no-such-group-xyz"), "{e}");
    assert!(api.requests().is_empty(), "nothing sent");
    assert!(!dir.path().join("feeder.toml").exists());
}

/// Ctrl-C while a poll is on its way: the server may already have handed out the token, so the
/// answer is awaited and, if it carries the token, saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_during_the_final_poll_still_saves_the_token() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply_with(200, vec![("x-delay-ms", "500".into())], collected(NEW_UUID));
    let watch = api.clone();
    let stop = async move {
        wait_until(10, "the poll", || watch.requests().len() >= 2).await;
    };
    let mut out = Recorded::default();
    let done = link::link(
        args(path.clone(), &api.server_name()),
        &pki.tls(),
        &mut out,
        stop,
    )
    .await
    .unwrap();
    assert_eq!(done.feeder_uuid.to_string(), NEW_UUID);
    assert_eq!(
        config::load(&path).unwrap().token.unwrap().expose(),
        NEW_TOKEN
    );
    let said = out.said.join("\n");
    assert!(said.contains("Finishing the current check…"), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_during_a_poll_that_is_still_pending_stops_after_it() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("feeder.toml");
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply_with(400, vec![("x-delay-ms", "300".into())], pending_poll(1));
    let watch = api.clone();
    let stop = async move {
        wait_until(10, "the poll", || watch.requests().len() >= 2).await;
    };
    let e = link::link(
        args(path.clone(), &api.server_name()),
        &pki.tls(),
        &mut Recorded::default(),
        stop,
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("Stopped"), "{e}");
    assert_eq!(api.requests().len(), 2, "no further polls");
    assert!(!path.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_past_its_lifetime_is_replaced_even_if_the_server_says_pending() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let mut s = started("BCDF-GHJK", 0);
    s["expires_in"] = json!(1);
    api.repeat("/api/link/start", 200, s);
    api.repeat("/api/link/poll", 400, pending_poll(0));
    let watch = api.clone();
    let stop = async move {
        wait_until(10, "a second code", || {
            watch
                .requests()
                .iter()
                .filter(|r| r.path == "/api/link/start")
                .count()
                >= 2
        })
        .await;
    };
    let mut out = Recorded::default();
    let e = link::link(
        args(dir.path().join("feeder.toml"), &api.server_name()),
        &pki.tls(),
        &mut out,
        stop,
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("Stopped"), "{e}");
    let r = api.requests();
    let starts: Vec<_> = r.iter().filter(|r| r.path == "/api/link/start").collect();
    // expires_in 1 s plus the 100 ms grace of the test timing.
    assert!(starts[1].at - starts[0].at >= Duration::from_millis(1100));
    assert!(r.iter().filter(|r| r.path == "/api/link/poll").count() >= 5);
    assert!(out.said.join("\n").contains(EXPIRED), "{:?}", out.said);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn polls_are_jittered_but_never_early() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.reply(200, started("BCDF-GHJK", 1));
    for _ in 0..4 {
        api.reply(400, pending_poll(1));
    }
    api.reply(200, collected(NEW_UUID));
    link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap();
    let r = api.requests();
    let gaps: Vec<_> = r.windows(2).map(|w| w[1].at - w[0].at).collect();
    assert!(
        gaps.iter().all(|g| *g >= Duration::from_secs(1)),
        "{gaps:?}"
    );
    assert!(
        gaps.iter().all(|g| *g < Duration::from_millis(1400)),
        "{gaps:?}"
    );
    assert!(
        gaps.windows(2)
            .any(|w| w[0].abs_diff(w[1]) > Duration::from_millis(5)),
        "not all the same: {gaps:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_wait_is_reminded_and_a_recovery_is_said() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.reply(200, started("BCDF-GHJK", 0));
    api.reply(503, json!({"error": "service unavailable"}));
    for _ in 0..8 {
        api.reply(400, pending_poll(0));
    }
    api.reply(200, collected(NEW_UUID));
    let mut a = args(dir.path().join("feeder.toml"), &api.server_name());
    a.timing.reminder_every = Duration::from_millis(150);
    let mut out = Recorded::default();
    link::link(a, &pki.tls(), &mut out, never()).await.unwrap();
    let said = out.said.join("\n");
    assert!(said.contains("Still trying…"), "{said}");
    assert!(out.said.iter().any(|l| l == "Connected again."), "{said}");
    assert!(
        said.contains("Still waiting for approval (code valid about 60 more minutes)…"),
        "{said}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawn_code_is_worded_as_any_expiry() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.reply(200, started("BCDF-GHJK", 0));
    api.reply(400, json!({"error": "expired_token"}));
    api.reply(200, started("LMNP-QRST", 0));
    api.reply(200, collected(NEW_UUID));
    let mut out = Recorded::default();
    link::link(
        args(dir.path().join("feeder.toml"), &api.server_name()),
        &pki.tls(),
        &mut out,
        never(),
    )
    .await
    .unwrap();
    let said = out.said.join("\n");
    assert!(said.contains(EXPIRED), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_server_while_polling_is_waited_out() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.reply(200, started("BCDF-GHJK", 0));
    api.reply_with(
        429,
        vec![("retry-after", "2".into())],
        json!({"error": "too many requests"}),
    );
    api.reply(200, collected(NEW_UUID));
    link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap();
    let r = api.requests();
    assert_eq!(r.len(), 3);
    assert!(
        r[2].at - r[1].at >= Duration::from_secs(2),
        "{:?}",
        r[2].at - r[1].at
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn twelve_failed_polls_in_a_row_stop() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.reply(200, started("BCDF-GHJK", 0));
    api.repeat(
        "/api/link/poll",
        503,
        json!({"error": "service unavailable"}),
    );
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("Nothing was changed"), "{e}");
    assert_eq!(api.requests().len(), 13, "a start and 12 polls");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tls_failure_while_polling_is_fatal() {
    let pki = Pki::new("test CA");
    let other = Pki::new("someone else's CA");
    let api =
        ApiServer::start_with_other(pki.acceptor(&["localhost"]), other.acceptor(&["localhost"]))
            .await;
    let dir = tempfile::tempdir().unwrap();
    api.reply(200, started("BCDF-GHJK", 1));
    api.repeat("/api/link/poll", 400, pending_poll(1));
    let watch = api.clone();
    tokio::spawn(async move {
        wait_until(10, "the start", || !watch.requests().is_empty()).await;
        watch.state.lock().unwrap().other_tls = true;
    });
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("identity"), "{e}");
    assert_eq!(api.requests().len(), 1);
    wait_until(5, "the server saw the refused handshake", || {
        api.state.lock().unwrap().tls_failures >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(api.state.lock().unwrap().tls_failures, 1, "not retried");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversized_answer_is_refused() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let mut s = started("BCDF-GHJK", 1);
    s["padding"] = json!("x".repeat(100 * 1024));
    api.reply(200, s);
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("couldn't be read"), "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_down_without_an_interval_adds_five_seconds() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.reply(200, started("BCDF-GHJK", 1));
    api.reply(400, json!({"error": "slow_down"}));
    api.reply(200, collected(NEW_UUID));
    link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap();
    let r = api.requests();
    assert!(
        r[2].at - r[1].at >= Duration::from_secs(6),
        "{:?}",
        r[2].at - r[1].at
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn at_most_24_codes_are_fetched() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.repeat("/api/link/start", 200, started("BCDF-GHJK", 0));
    api.repeat("/api/link/poll", 400, json!({"error": "expired_token"}));
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("not approved in time"), "{e}");
    let starts = api
        .requests()
        .iter()
        .filter(|r| r.path == "/api/link/start")
        .count();
    assert_eq!(starts, 24);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_start_shows_the_servers_words() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    api.reply(
        400,
        json!({"error": "software must be 1 to 64 printable characters\u{202e}", "field": "software"}),
    );
    let e = link_quietly(&pki, &api, dir.path().join("feeder.toml"))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("software must be 1 to 64 printable characters")
            && e.contains("Nothing was changed"),
        "{e}"
    );
    assert!(!e.contains('\u{202e}'), "bidi control stripped: {e:?}");
}

/// A setting changed while the code waited for approval (a port, say) is kept: the settings
/// are read again when the token arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_changed_while_waiting_are_kept() {
    let (pki, api) = api().await;
    let dir = tempfile::tempdir().unwrap();
    let (path, mut cfg) = config_file(dir.path(), &api.server_name(), None);
    api.reply(200, started("BCDF-GHJK", 0));
    api.reply(400, pending_poll(0));
    api.reply_with(200, vec![("x-delay-ms", "300".into())], collected(NEW_UUID));
    let (watch, edit, moved) = (api.clone(), path.clone(), cfg.beast_port + 5000);
    cfg.beast_port = moved;
    let change = async move {
        wait_until(10, "the first poll", || watch.requests().len() >= 2).await;
        config::save(&edit, &cfg).unwrap();
        pending::<()>().await
    };
    let (tls, mut out) = (pki.tls(), Recorded::default());
    let linking = link::link(
        args(path.clone(), &api.server_name()),
        &tls,
        &mut out,
        never(),
    );
    tokio::select! {
        r = linking => { r.unwrap(); }
        () = change => {}
    }
    let saved = config::load(&path).unwrap();
    assert_eq!(saved.token.unwrap().expose(), NEW_TOKEN);
    assert_eq!(saved.beast_port, moved, "the port set meanwhile");
}
