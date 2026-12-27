//! The poster behind ships, drones and Remote ID: linking again, refusals, an outage.
mod common;

use std::time::Duration;

use common::*;
use oceania_feeder::{ais, post};

const S: &str = "!AIVDM,1,1,,B,15M67FC000G?ufbE`FepT@3n00Sa,0*5C";
const TOKEN_2: &str = "adsbfeed_TESTotherTOKENvalue0123456789abcdefghijklmnop";

fn fast_posts(q: &ais::Queue) -> post::Post<ais::Queue> {
    let mut p = ais::posts(q.clone());
    p.timing = post::Timing {
        every: Duration::from_millis(30),
        more: Duration::from_millis(30),
        refused: Duration::from_secs(60),
        busy: Duration::from_millis(30),
        failed: Duration::from_millis(30),
    };
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn linking_again_is_used_without_a_restart_and_nothing_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::new("Test CA");
    let server = ApiServer::start(pki.acceptor(&["localhost"])).await;
    server.reply(401, serde_json::json!({}));
    server.repeat("/feed/ais", 200, serde_json::json!({}));
    let (cfg, _) = config_file(dir.path(), &server.server_name(), Some(TOKEN));
    let q = ais::Queue::default();
    q.push(S.to_owned());
    let task = tokio::spawn(post::run(cfg.clone(), pki.tls(), fast_posts(&q)));
    wait_until(10, "the first post", || server.requests().len() == 1).await;
    // refused: it waits, and the same token isn't tried again
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!((server.requests().len(), q.len()), (1, 1));
    // linked again: the new token is used, with what waited
    let text = std::fs::read_to_string(&cfg)
        .unwrap()
        .replace(TOKEN, TOKEN_2);
    std::fs::write(&cfg, text).unwrap();
    wait_until(10, "the post under the new link", || {
        server.requests().len() == 2 && q.is_empty()
    })
    .await;
    let r = server.requests();
    assert_eq!(
        r[0].authorization.as_deref(),
        Some(&*format!("Bearer {TOKEN}"))
    );
    assert_eq!(
        r[1].authorization.as_deref(),
        Some(&*format!("Bearer {TOKEN_2}"))
    );
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_or_failing_server_gets_it_later_and_a_bad_post_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let pki = Pki::new("Test CA");
    let server = ApiServer::start(pki.acceptor(&["localhost"])).await;
    for st in [429, 503, 200, 400] {
        server.reply(st, serde_json::json!({}));
    }
    let (cfg, _) = config_file(dir.path(), &server.server_name(), Some(TOKEN));
    let q = ais::Queue::default();
    q.push(S.to_owned());
    let task = tokio::spawn(post::run(cfg, pki.tls(), fast_posts(&q)));
    wait_until(10, "three posts", || {
        server.requests().len() == 3 && q.is_empty()
    })
    .await;
    q.push(S.to_owned());
    wait_until(10, "the refused post", || server.requests().len() == 4).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!((server.requests().len(), q.len()), (4, 0));
    task.abort();
}
