//! The local map (`map_port`): what the local network can and can't reach.
mod common;

use std::{path::Path, time::Duration};

use common::*;
use oceania_feeder::{map, tls::Tls};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

async fn ask(port: u16, request: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, head.to_owned(), body.to_owned())
}

async fn get(port: u16, path: &str) -> (u16, String, String) {
    ask(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: pi:8504\r\nX-Feeder: 1\r\n\r\n"),
    )
    .await
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_map_serves_its_files_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let html = dir.path().join("map");
    let data = dir.path().join("data");
    write(&html.join("index.html"), "<title>tar1090</title>");
    write(&html.join("network/index.html"), "Network");
    write(&dir.path().join("secret.txt"), "MARKER-SECRET");
    std::fs::create_dir_all(&data).unwrap();
    let (cfg_path, _) = config_file(dir.path(), "localhost:1", None);
    let port = free_port();
    let paths = map::Paths {
        html: html.clone(),
        data: data.clone(),
    };
    let task =
        tokio::spawn(async move { map::serve(port, &paths, &cfg_path, &Tls::webpki()).await });
    wait_until(10, "the map listens", || {
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    })
    .await;

    let (st, head, body) = get(port, "/").await;
    assert_eq!(st, 200);
    assert!(
        head.contains("text/html") && body.contains("tar1090"),
        "{head}"
    );
    assert!(head.contains("X-Content-Type-Options: nosniff"));
    let (st, _, body) = get(port, "/network/").await;
    assert_eq!((st, body.as_str()), (200, "Network"));
    let (st, head, _) = get(port, "/network").await;
    assert!(st == 301 && head.contains("Location: /network/"), "{head}");

    // no receiver yet: the page still loads, empty, and the banner is told why
    let (st, head, body) = get(port, "/data/aircraft.json").await;
    assert!(
        st == 200 && head.contains("X-Feeder-Stand-In: 1") && body.contains("\"aircraft\":[]"),
        "{head}{body}"
    );
    let (_, _, body) = get(port, "/data/receiver.json").await;
    assert!(body.contains("no receiver"));
    assert_eq!(get(port, "/data/stats.json").await.0, 404);
    let (_, _, body) = get(port, "/api/config").await;
    assert!(body.contains("\"dongle\":\"missing\""), "{body}");
    // readsb writes: its files are served as they are
    write(
        &data.join("aircraft.json"),
        "{\"now\":1,\"aircraft\":[{\"hex\":\"7c1234\"}]}",
    );
    let (st, head, body) = get(port, "/data/aircraft.json").await;
    assert!(
        st == 200 && !head.contains("Stand-In") && body.contains("7c1234"),
        "{head}{body}"
    );
    assert!(
        get(port, "/api/config")
            .await
            .2
            .contains("\"dongle\":\"ok\"")
    );

    // nothing outside the folders, nothing about the link, nothing but GET and HEAD
    for bad in [
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/.git/config",
        "/data/../secret.txt",
    ] {
        let (st, _, body) = get(port, bad).await;
        assert!(st == 400 || st == 404, "{bad}: {st}");
        assert!(!body.contains("MARKER-SECRET"), "{bad}");
    }
    for p in ["/api/link", "/api/link/start", "/api/status"] {
        assert_eq!(get(port, p).await.0, 404, "{p}");
    }
    let (st, _, _) = ask(
        port,
        "POST /api/link/start HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert_eq!(st, 405);
    let (st, _, body) = ask(port, "HEAD / HTTP/1.1\r\n\r\n").await;
    assert!(st == 200 && body.is_empty());

    // the network view of a feeder that isn't linked says so, without asking anyone
    let (st, _, body) = get(port, "/api/around/ships").await;
    assert!(st == 409 && body.contains("not linked"), "{st} {body}");
    assert_eq!(get(port, "/api/around/ships?nm=999").await.0, 400);
    // another site can't ask for it, nor read the page under a name of its own
    let (st, _, _) = ask(
        port,
        "GET /api/around/ships HTTP/1.1\r\nHost: pi:8504\r\n\r\n",
    )
    .await;
    assert_eq!(st, 403);
    let (st, _, body) = ask(
        port,
        "GET /data/receiver.json HTTP/1.1\r\nHost: evil.example:8504\r\n\r\n",
    )
    .await;
    assert!(st == 403 && !body.contains("version"), "{st} {body}");
    task.abort();
}
