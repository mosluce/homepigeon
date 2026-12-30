use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Router, routing::get};
use homepigeon_core::{
    sensitive::Sensitive,
    tunnel::{Tunnel, TunnelStatus},
};
use homepigeon_tunnel::{Cloudflared, OwnUrl, PublicUrl, Release, Timing};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

const INSTANCE: &str = "this-instance";

fn fast() -> Timing {
    let ms = Duration::from_millis;
    Timing {
        interval: ms(50),
        eager: ms(30),
        connect: ms(20_000),
        settle: ms(300),
        backoff: ms(20),
        backoff_network: ms(100),
        backoff_service: ms(60_000),
    }
}

/// Where the internet would be asked: answers for whatever the test says the
/// public URL leads to.
#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Here,
    /// Cloudflare's own error page, or somebody else's server.
    Elsewhere,
    Down,
}

async fn edge() -> (Arc<Mutex<Edge>>, String) {
    let state = Arc::new(Mutex::new(Edge::Here));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let current = state.clone();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0; 4096]).await;
            let (status, body) = match *current.lock().unwrap() {
                Edge::Here => ("200 OK", INSTANCE),
                Edge::Elsewhere => ("530 Unknown", "error code: 1033"),
                Edge::Down => continue,
            };
            let length = body.len();
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    (state, url)
}

/// Stands in for the webhook listener.
async fn target() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route("/healthz", get(async || INSTANCE));
    tokio::spawn(async move { axum::serve(listener, app).await });
    address
}

struct Fixture {
    dir: tempfile::TempDir,
    edge: Arc<Mutex<Edge>>,
    target: SocketAddr,
    status: watch::Receiver<TunnelStatus>,
    shutdown: CancellationToken,
    task: Option<JoinHandle<()>>,
}

fn program(dir: &Path) -> PathBuf {
    let name = format!("cloudflared{}", std::env::consts::EXE_SUFFIX);
    let path = dir.join(name);
    fs::copy(env!("CARGO_BIN_EXE_fake-cloudflared"), &path).unwrap();
    path
}

impl Fixture {
    async fn start(
        mode: &str,
        first: Edge,
        build: impl Fn(PathBuf, &str) -> Box<dyn Tunnel>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("mode"), mode).unwrap();
        let (edge, url) = edge().await;
        *edge.lock().unwrap() = first;
        let tunnel = build(program(dir.path()), &url);
        let (sender, status) = watch::channel(TunnelStatus::Starting);
        let shutdown = CancellationToken::new();
        let target = target().await;
        let stop = shutdown.clone();
        let task = tokio::spawn(async move { tunnel.run(target, sender, stop).await.unwrap() });
        Self {
            dir,
            edge,
            target,
            status,
            shutdown,
            task: Some(task),
        }
    }

    async fn quick(mode: &str, first: Edge) -> Self {
        Self::start(mode, first, |program, edge| {
            Box::new(Cloudflared::quick(program).for_test(edge, fast()))
        })
        .await
    }

    fn set(&self, edge: Edge) {
        *self.edge.lock().unwrap() = edge;
    }

    async fn online(&mut self, url: &str) {
        let wanted = TunnelStatus::Online {
            public_url: url.into(),
        };
        self.reaches(url, |status| *status == wanted).await;
    }

    async fn offline(&mut self, why: &str) {
        self.reaches(
            why,
            |status| matches!(status, TunnelStatus::Offline { reason } if reason.contains(why)),
        )
        .await;
    }

    async fn reaches(&mut self, what: &str, wanted: impl Fn(&TunnelStatus) -> bool) {
        let mut last = self.status.clone();
        let wait = self.status.wait_for(|status| wanted(status));
        if tokio::time::timeout(Duration::from_secs(20), wait)
            .await
            .is_err()
        {
            panic!("never {what}: {:?}", *last.borrow_and_update());
        }
    }

    fn starts(&self) -> Vec<Value> {
        let notes = fs::read_to_string(self.dir.path().join("starts")).unwrap_or_default();
        notes
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn alive(&self) -> u64 {
        fs::metadata(self.dir.path().join("alive")).map_or(0, |m| m.len())
    }

    async fn stop(&mut self) {
        self.shutdown.cancel();
        let task = self.task.take().unwrap();
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("it did not stop")
            .unwrap();
    }
}

fn args(start: &Value) -> Vec<&str> {
    let args = start["args"].as_array().unwrap();
    args.iter().map(|arg| arg.as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_quick_tunnel_leads_to_the_webhook_and_ends_with_the_broker() {
    let mut f = Fixture::quick("", Edge::Here).await;
    f.online("https://fake-1.trycloudflare.com").await;
    let starts = f.starts();
    let args = args(&starts[0]);
    let target = format!("http://{}", f.target);
    assert_eq!(args.last(), Some(&target.as_str()));
    assert!(args.contains(&"--no-autoupdate"));
    // Not the user's own configuration.
    assert_eq!(starts[0]["config"], "{}\n");
    assert_eq!(starts[0]["env"], serde_json::json!([]));

    f.stop().await;
    f.offline("已停止").await;
    let before = f.alive();
    assert!(before > 0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.alive(), before, "cloudflared still runs");
}

#[tokio::test]
async fn cloudflared_is_started_again_after_a_crash() {
    let mut f = Fixture::quick("", Edge::Here).await;
    for number in 1..=3 {
        f.online(&format!("https://fake-{number}.trycloudflare.com"))
            .await;
        fs::write(f.dir.path().join(format!("die-{number}")), "").unwrap();
        f.offline("no more connections").await;
    }
    f.online("https://fake-4.trycloudflare.com").await;
    f.stop().await;
}

#[tokio::test]
async fn a_url_that_stops_leading_here_is_replaced() {
    let mut f = Fixture::quick("", Edge::Here).await;
    f.online("https://fake-1.trycloudflare.com").await;
    f.set(Edge::Elsewhere);
    f.offline("沒有連到這台電腦").await;
    while f.starts().len() < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f.set(Edge::Here);
    f.online("https://fake-2.trycloudflare.com").await;
    f.stop().await;
}

/// As after sleeping, or when changing to another Wi-Fi.
#[tokio::test]
async fn losing_the_network_keeps_the_url() {
    let mut f = Fixture::quick("", Edge::Here).await;
    f.online("https://fake-1.trycloudflare.com").await;
    f.set(Edge::Down);
    f.offline("請檢查網路").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    f.set(Edge::Here);
    f.online("https://fake-1.trycloudflare.com").await;
    assert_eq!(f.starts().len(), 1);
    f.stop().await;
}

/// Seen in practice: connected, but the URL never works.
#[tokio::test]
async fn a_tunnel_that_only_claims_to_work_is_not_online() {
    let mut f = Fixture::quick("", Edge::Elsewhere).await;
    f.offline("沒有生效（HTTP 530）").await;
    let since = Instant::now();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The service gets time to recover.
    assert!(f.starts().len() <= 5, "{:?}", since.elapsed());
    f.set(Edge::Here);
    f.reaches("online", |s| matches!(s, TunnelStatus::Online { .. }))
        .await;
    f.stop().await;
}

#[tokio::test]
async fn being_refused_is_explained() {
    let mut f = Fixture::quick("refuse", Edge::Here).await;
    f.offline("429 Too Many Requests").await;
    f.stop().await;
}

#[tokio::test]
async fn a_cloudflared_that_never_connects_is_given_up() {
    let mut f = Fixture::start("silent", Edge::Here, |program, edge| {
        let mut timing = fast();
        timing.connect = Duration::from_millis(500);
        Box::new(Cloudflared::quick(program).for_test(edge, timing))
    })
    .await;
    f.offline("無法連線").await;
    f.stop().await;
}

#[tokio::test]
async fn a_named_tunnel_keeps_its_token_out_of_the_arguments() {
    let mut f = Fixture::start("", Edge::Here, |program, edge| {
        let url = PublicUrl::parse("https://bot.example.com").unwrap();
        let token = Sensitive::new("NAMED-TOKEN".to_string());
        Box::new(Cloudflared::named(program, token, url).for_test(edge, fast()))
    })
    .await;
    f.online("https://bot.example.com").await;
    let starts = f.starts();
    assert!(args(&starts[0]).contains(&"run"));
    assert!(!starts[0]["args"].to_string().contains("NAMED-TOKEN"));
    let env = serde_json::json!([["TUNNEL_TOKEN", "NAMED-TOKEN"]]);
    assert_eq!(starts[0]["env"], env);
    f.stop().await;
}

#[tokio::test]
async fn the_users_own_url_is_only_watched() {
    let mut f = Fixture::start("", Edge::Elsewhere, |_, edge| {
        let url = PublicUrl::parse("https://bot.example.com/").unwrap();
        Box::new(OwnUrl::new(url).for_test(edge, fast()))
    })
    .await;
    f.offline("HTTP 530").await;
    f.set(Edge::Here);
    f.online("https://bot.example.com").await;
    f.set(Edge::Down);
    f.offline("請檢查網路").await;
    f.stop().await;
    assert_eq!(f.starts().len(), 0);
}

#[tokio::test]
async fn nothing_is_exposed_without_a_webhook_listener() {
    let dir = tempfile::tempdir().unwrap();
    let tunnel = Cloudflared::quick(program(dir.path()));
    let (sender, _status) = watch::channel(TunnelStatus::Starting);
    let nowhere = "127.0.0.1:1".parse().unwrap();
    assert!(
        tunnel
            .run(nowhere, sender, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(!dir.path().join("starts").exists());
}

#[tokio::test]
#[ignore = "opens a real quick tunnel to a page that says nothing of interest"]
async fn a_real_quick_tunnel_works() {
    let tools = tempfile::tempdir().unwrap();
    let release = Release::for_this_computer().expect("no file for this platform");
    let program = release.download(tools.path(), |_| ()).await.unwrap();
    let (sender, mut status) = watch::channel(TunnelStatus::Starting);
    let shutdown = CancellationToken::new();
    let (target, stop) = (target().await, shutdown.clone());
    let task =
        tokio::spawn(async move { Cloudflared::quick(program).run(target, sender, stop).await });
    let since = Instant::now();
    let changed = status.wait_for(|s| *s != TunnelStatus::Starting);
    let result = tokio::time::timeout(Duration::from_secs(150), changed).await;
    let result = result.unwrap().unwrap().clone();
    println!("after {:?}: {result:?}", since.elapsed());
    shutdown.cancel();
    task.await.unwrap().unwrap();
    assert!(matches!(result, TunnelStatus::Online { .. }));
}
