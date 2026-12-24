//! Uses the console the way a browser does, with everything outside this
//! process replaced.

#[path = "../../channel-line/tests/fake_menus/mod.rs"]
mod fake_menus;

use std::{
    collections::HashMap,
    io::{self, Write},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use homepigeon_autostart::Autostart;
use homepigeon_console::Console;
use homepigeon_core::{
    agent::{
        Agent, AgentError, AgentInfo, ApprovalId, ApprovalRequest, RunHost, RunOutcome, RunRequest,
    },
    sensitive::Sensitive,
    testing::{FakeAgent, FakeTunnel},
    tunnel::{Tunnel, TunnelError, TunnelStatus},
};
use homepigeon_engine::{Engine, Fakes, LineState};
use homepigeon_store::{
    Store,
    secrets::{SecretError, SecretName, SecretStore},
};
use reqwest::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::{net::TcpListener, sync::watch};
use tokio_util::sync::CancellationToken;

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "PRIVATE-access-token";
const OTHER_WEBHOOK: &str = "https://other.example/hook";

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What all tests in this file logged at the default level.
static LOG: LazyLock<Log> = LazyLock::new(|| {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(move || writer.clone())
        .init();
    log
});

#[derive(Default)]
struct Memory(Mutex<HashMap<&'static str, Sensitive<String>>>);

fn key(name: SecretName) -> &'static str {
    match name {
        SecretName::LineChannelSecret => "secret",
        SecretName::LineAccessToken => "token",
        SecretName::TunnelToken => "tunnel",
    }
}

impl SecretStore for Memory {
    fn get(&self, name: SecretName) -> Result<Option<Sensitive<String>>, SecretError> {
        Ok(self.0.lock().unwrap().get(key(name)).cloned())
    }

    fn set(&self, name: SecretName, value: &Sensitive<String>) -> Result<(), SecretError> {
        self.0.lock().unwrap().insert(key(name), value.clone());
        Ok(())
    }

    fn delete(&self, name: SecretName) -> Result<(), SecretError> {
        self.0.lock().unwrap().remove(key(name));
        Ok(())
    }
}

/// Never gets a URL.
struct DeadTunnel;

#[async_trait]
impl Tunnel for DeadTunnel {
    async fn run(
        &self,
        _: std::net::SocketAddr,
        status: watch::Sender<TunnelStatus>,
        shutdown: CancellationToken,
    ) -> Result<(), TunnelError> {
        status.send_replace(TunnelStatus::Offline {
            reason: "it is dead".into(),
        });
        shutdown.cancelled().await;
        Ok(())
    }
}

/// Works except while this is true.
struct Fragile(watch::Sender<bool>);

#[async_trait]
impl Tunnel for Fragile {
    async fn run(
        &self,
        _: std::net::SocketAddr,
        status: watch::Sender<TunnelStatus>,
        shutdown: CancellationToken,
    ) -> Result<(), TunnelError> {
        let mut broken = self.0.subscribe();
        loop {
            status.send_replace(if *broken.borrow_and_update() {
                TunnelStatus::Offline {
                    reason: "it broke".into(),
                }
            } else {
                TunnelStatus::Online {
                    public_url: "https://fake.example".into(),
                }
            });
            tokio::select! {
                _ = broken.changed() => {}
                () = shutdown.cancelled() => return Ok(()),
            }
        }
    }
}

/// LINE's side.
struct Line {
    webhook: String,
    bot: &'static str,
    replies: Vec<String>,
    menus: fake_menus::FakeMenus,
}

type Shared = Arc<Mutex<Line>>;

async fn start_line(line: Shared) -> String {
    async fn info(State(line): State<Shared>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
        if headers["authorization"] != format!("Bearer {TOKEN}") {
            return (StatusCode::UNAUTHORIZED, Json(json!({ "message": "no" })));
        }
        let bot = line.lock().unwrap().bot;
        let info = json!({ "userId": bot, "basicId": "@pigeon", "displayName": "<b>Pigeon</b>" });
        (StatusCode::OK, Json(info))
    }
    async fn endpoint(State(line): State<Shared>) -> Json<Value> {
        Json(json!({ "endpoint": line.lock().unwrap().webhook, "active": true }))
    }
    async fn set_endpoint(State(line): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
        line.lock().unwrap().webhook = body["endpoint"].as_str().unwrap().into();
        Json(json!({}))
    }
    async fn reply(State(line): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
        line.lock()
            .unwrap()
            .replies
            .push(body["messages"].to_string());
        Json(json!({}))
    }
    let menus = line.lock().unwrap().menus.router();
    let app = Router::new()
        .route("/v2/bot/info", get(info))
        .route(
            "/v2/bot/channel/webhook/endpoint",
            get(endpoint).put(set_endpoint),
        )
        .route(
            "/v2/bot/channel/webhook/test",
            post(async || Json(json!({ "success": true, "statusCode": 200 }))),
        )
        .route("/v2/bot/message/reply", post(reply))
        .route(
            "/v2/bot/chat/loading/start",
            post(async || (StatusCode::ACCEPTED, Json(json!({})))),
        )
        .with_state(line)
        .merge(menus);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

struct Fixture {
    dir: tempfile::TempDir,
    line: Shared,
    engine: Arc<Engine>,
    http: Client,
    /// Without the slash at the end.
    url: String,
    origin: String,
    key: String,
    cookie: String,
    shutdown: CancellationToken,
    events: Mutex<u32>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn keychain() -> Result<Arc<dyn SecretStore>, SecretError> {
    Ok(Arc::new(Memory::default()))
}

impl Fixture {
    async fn new(
        approval: Option<ApprovalRequest>,
        secrets: Result<Arc<dyn SecretStore>, SecretError>,
    ) -> Self {
        let tunnel = FakeTunnel {
            public_url: "https://fake.example".into(),
        };
        Self::with_tunnel(approval, secrets, Arc::new(tunnel)).await
    }

    async fn with_tunnel(
        approval: Option<ApprovalRequest>,
        secrets: Result<Arc<dyn SecretStore>, SecretError>,
        tunnel: Arc<dyn Tunnel>,
    ) -> Self {
        Self::with(Arc::new(FakeAgent { approval }), secrets, tunnel).await
    }

    async fn with(
        agent: Arc<dyn Agent>,
        secrets: Result<Arc<dyn SecretStore>, SecretError>,
        tunnel: Arc<dyn Tunnel>,
    ) -> Self {
        LazyLock::force(&LOG);
        let line = Arc::new(Mutex::new(Line {
            webhook: String::new(),
            bot: "bot-1",
            replies: Vec::new(),
            menus: Default::default(),
        }));
        let fakes = Fakes {
            line_api: start_line(line.clone()).await,
            secrets,
            agent,
            tunnel,
        };
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let engine = Engine::for_test(store, dir.path().into(), fakes).unwrap();
        let engine = Arc::new(engine);
        let console = Console::bind(engine.clone()).await.unwrap();
        let shutdown = CancellationToken::new();
        let mut fixture = Self {
            dir,
            line,
            http: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            url: console.url().trim_end_matches('/').to_string(),
            origin: format!("http://{}", console.address()),
            key: console.key().expose().clone(),
            cookie: String::new(),
            shutdown: shutdown.clone(),
            events: Mutex::new(0),
            engine: engine.clone(),
        };
        tokio::spawn(console.serve(shutdown.clone()));
        tokio::spawn(async move { engine.run(shutdown).await });
        let login = fixture.http.get(fixture.link().await).send().await.unwrap();
        assert_eq!(login.status(), 303);
        let cookie = login.headers()["set-cookie"].to_str().unwrap();
        assert!(cookie.ends_with("; HttpOnly; SameSite=Strict"), "{cookie}");
        let path = fixture.url.strip_prefix(&fixture.origin).unwrap();
        assert!(cookie.contains(&format!("; Path={path}/;")), "{cookie}");
        fixture.cookie = cookie.split(';').next().unwrap().to_string();
        fixture
    }

    /// Past the choice of the agent and the check of the computer.
    async fn begin(&self) -> String {
        self.act("choose-agent", &[("kind", "claude")]).await;
        self.finish_check().await;
        self.act("environment", &[("action", "continue")]).await;
        self.wait_for("setup", "選擇工作目錄").await
    }

    /// Skips what can wait, such as the port that another test uses.
    async fn finish_check(&self) -> String {
        loop {
            let page = self.wait_for("setup", "<div class=\"row\">\n").await;
            if page.contains("value=\"continue\"") {
                return page;
            }
            assert!(page.contains("value=\"skip\""), "{page}");
            self.act("environment", &[("action", "skip")]).await;
        }
    }

    async fn state(&self) -> Value {
        let request = self.http.post(format!("{}/state", self.url));
        let response = request.bearer_auth(&self.key).send().await.unwrap();
        assert_eq!(response.status(), 200);
        response.json().await.unwrap()
    }

    /// With every step of the setup done, for the user `me`.
    async fn ready(approval: Option<ApprovalRequest>) -> Self {
        let tunnel = Fragile(watch::Sender::new(false));
        Self::ready_with(approval, Arc::new(tunnel)).await
    }

    async fn ready_with(approval: Option<ApprovalRequest>, tunnel: Arc<dyn Tunnel>) -> Self {
        let f = Self::with_tunnel(approval, keychain(), tunnel).await;
        f.begin().await;
        let work = f.dir.path().to_str().unwrap().to_string();
        f.act("working-dir", &[("path", &work), ("confirmed", "yes")])
            .await;
        f.act(
            "line",
            &[("channel_secret", SECRET), ("access_token", TOKEN)],
        )
        .await;
        f.act("public", &[("kind", "quick"), ("port", "0")]).await;
        f.wait_for("setup", "配對你的 LINE 帳號").await;
        f.pair("me").await;
        f
    }

    async fn pair(&self, user: &str) {
        self.act("pairing", &[("action", "start"), ("confirmed", "yes")])
            .await;
        let page = self.page("settings").await;
        let code = page.split_once("<p class=\"code\">").unwrap().1;
        let code = code.split_once("</p>").unwrap().0;
        assert_eq!(self.say(user, code).await, 200);
    }

    async fn link(&self) -> String {
        let request = self.http.post(format!("{}/login-links", self.url));
        let response = request.bearer_auth(&self.key).send().await.unwrap();
        assert_eq!(response.status(), 200);
        response.text().await.unwrap()
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.http.get(format!("{}/{path}", self.url))
    }

    fn post(&self, path: &str, form: &[(&str, &str)]) -> RequestBuilder {
        let body: Vec<_> = form
            .iter()
            .map(|(name, value)| {
                let value: String = value.bytes().map(|b| format!("%{b:02x}")).collect();
                format!("{name}={value}")
            })
            .collect();
        self.http
            .post(format!("{}/{path}", self.url))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body.join("&"))
    }

    async fn page(&self, path: &str) -> String {
        let response = self.get(path).header("cookie", &self.cookie).send().await;
        let response = response.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, 200, "{path}: {text}");
        text
    }

    /// Sends a form as the page would, and returns the page it leads to.
    async fn act(&self, path: &str, form: &[(&str, &str)]) -> String {
        let request = self
            .post(path, form)
            .header("cookie", &self.cookie)
            .header("origin", &self.origin);
        let response: Response = request.send().await.unwrap();
        if response.status() == 200 {
            return response.text().await.unwrap();
        }
        assert_eq!(response.status(), 303, "{path}");
        let next = response.headers()["location"].to_str().unwrap().to_string();
        self.page(&next).await
    }

    async fn wait_for(&self, path: &str, text: &str) -> String {
        let since = Instant::now();
        loop {
            let page = self.page(path).await;
            if page.contains(text) {
                return page;
            }
            let waited = since.elapsed();
            assert!(waited < Duration::from_secs(20), "no {text:?} in {page}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn webhook(&self) -> String {
        let since = Instant::now();
        loop {
            if let LineState::Running(address) = self.engine.overview().await.unwrap().line {
                return format!("http://{address}");
            }
            assert!(since.elapsed() < Duration::from_secs(20));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Sends a message the way LINE does.
    async fn say(&self, user: &str, text: &str) -> u16 {
        let n = {
            let mut events = self.events.lock().unwrap();
            *events += 1;
            *events
        };
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
        let body = json!({ "destination": "bot-1", "events": [{
            "type": "message", "mode": "active", "timestamp": now,
            "webhookEventId": format!("event-{n}"), "replyToken": format!("reply-{n}"),
            "deliveryContext": { "isRedelivery": false },
            "source": { "type": "user", "userId": user },
            "message": { "id": n.to_string(), "type": "text", "text": text },
        }]})
        .to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
        mac.update(body.as_bytes());
        let signature = BASE64_STANDARD.encode(mac.finalize().into_bytes());
        let request = self
            .http
            .post(format!("{}/line/webhook", self.webhook().await))
            .header("x-line-signature", signature)
            .body(body);
        request.send().await.unwrap().status().as_u16()
    }

    async fn reply_with(&self, text: &str) {
        let since = Instant::now();
        loop {
            let replies = self.line.lock().unwrap().replies.clone();
            if replies.iter().any(|reply| reply.contains(text)) {
                return;
            }
            let waited = since.elapsed();
            assert!(waited < Duration::from_secs(20), "{text:?}: {replies:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn request(id: &str) -> ApprovalRequest {
    ApprovalRequest {
        id: ApprovalId::new(id),
        tool: "Bash".into(),
        input: Sensitive::new(r#"{"command":"echo PRIVATE-command"}"#.into()),
    }
}

const PAGES: [&str; 12] = [
    "",
    "setup",
    "status",
    "history",
    "run?id=1",
    "settings",
    "folders",
    "rich-menu",
    "rich-menu-row",
    "style.css",
    "live.js",
    "nothing",
];
const ACTIONS: [&str; 19] = [
    "choose-agent",
    "sign-in",
    "environment",
    "agent",
    "working-dir",
    "new-folder",
    "line",
    "secrets-file",
    "public",
    "cloudflared",
    "replace-webhook",
    "pairing",
    "unpair",
    "push",
    "rich-menu",
    "autostart",
    "decide",
    "stop",
    "erase-history",
];

#[tokio::test]
async fn nothing_works_without_a_session() {
    let f = Fixture::new(None, keychain()).await;
    for page in PAGES {
        for cookie in ["", "homepigeon_session=", "homepigeon_session=0"] {
            let request = f.get(page).header("cookie", cookie);
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), 401, "{page}");
            let text = response.text().await.unwrap();
            assert!(text.contains("homepigeon open") && !text.contains("fake-agent"));
        }
    }
    for action in ACTIONS {
        let request = f.post(action, &[]).header("origin", &f.origin);
        assert_eq!(request.send().await.unwrap().status(), 401, "{action}");
    }
    // Not even that there is a console.
    let outside = f.http.get(format!("{}/", f.origin)).send().await.unwrap();
    assert_eq!(outside.status(), 404);
}

#[tokio::test]
async fn a_link_signs_in_once_and_only_our_command_gets_one() {
    let f = Fixture::new(None, keychain()).await;
    let link = f.link().await;
    let open = async || f.http.get(&link).send().await.unwrap().status();
    assert_eq!(open().await, 303);
    assert_eq!(open().await, 401);
    assert_eq!(f.get("login").send().await.unwrap().status(), 401);

    let ask = || f.post("login-links", &[]);
    for refused in [
        ask(),
        ask().bearer_auth("wrong"),
        // A session is not enough, and a browser never gets one.
        ask()
            .header("cookie", &f.cookie)
            .header("origin", &f.origin),
        ask().bearer_auth(&f.key).header("origin", &f.origin),
    ] {
        assert_eq!(refused.send().await.unwrap().status(), 401);
    }
}

#[tokio::test]
async fn other_websites_can_neither_read_nor_change_anything() {
    let f = Fixture::new(None, keychain()).await;
    // DNS rebinding: the browser believes to talk to another site.
    let port = f.origin.rsplit(':').next().unwrap().to_string();
    for host in [
        "evil.example".to_string(),
        format!("evil.example:{port}"),
        format!("localhost:{port}"),
        "127.0.0.1".into(),
    ] {
        for path in ["status", "login?link=x"] {
            let request = f.get(path).header("host", &host);
            let response = request.header("cookie", &f.cookie).send().await.unwrap();
            assert_eq!(response.status(), 403, "{host}");
        }
        let ask = f.post("login-links", &[]).bearer_auth(&f.key);
        let response = ask.header("host", &host).send().await.unwrap();
        assert_eq!(response.status(), 403);
    }
    // CSRF: a form elsewhere, sent with the owner's cookie.
    for action in ACTIONS {
        let form = [("confirmed", "yes"), ("push", "approvals")];
        for origin in [
            None,
            Some("null".to_string()),
            Some("https://evil.example".into()),
            Some("http://127.0.0.1:1".into()),
            Some(format!("{}.evil.example", f.origin)),
        ] {
            let mut request = f.post(action, &form).header("cookie", &f.cookie);
            if let Some(origin) = &origin {
                request = request.header("origin", origin);
            }
            let status = request.send().await.unwrap().status();
            assert_eq!(status, 403, "{action} from {origin:?}");
        }
    }
    let page = f.page("settings").await;
    assert!(page.contains("value=\"off\" selected"));

    let response = f.get("status").header("cookie", &f.cookie).send().await;
    let headers = response.unwrap().headers().clone();
    let policy = headers["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("default-src 'none'") && policy.contains("frame-ancestors 'none'"));
    assert!(headers.get("access-control-allow-origin").is_none());
    assert_eq!(headers["cache-control"], "no-store");
}

#[tokio::test]
async fn the_setup_leads_from_nothing_to_an_answer() {
    let f = Fixture::new(None, keychain()).await;
    f.line.lock().unwrap().webhook = OTHER_WEBHOOK.into();
    f.begin().await;

    // Mistakes are explained and keep what was typed.
    let page = f.act("working-dir", &[("path", "relative/<dir>")]).await;
    assert!(page.contains("絕對路徑。") && page.contains("relative/&#60;dir&#62;"));
    let work = f.dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join(".mcp.json"), "{}").unwrap();
    let work = work.to_str().unwrap();
    let page = f.act("working-dir", &[("path", work)]).await;
    assert!(page.contains("會自動執行") && page.contains(".mcp.json"));
    // Seeing the risk is not agreeing to it.
    assert!(f.page("setup").await.contains("選擇工作目錄"));
    let page = f
        .act("working-dir", &[("path", work), ("confirmed", "yes")])
        .await;
    assert!(page.contains("連結 LINE 官方帳號"));

    let line = |secret, token| [("channel_secret", secret), ("access_token", token)];
    let page = f.act("line", &line("short", TOKEN)).await;
    assert!(page.contains("應為 32 個英數字元"));
    let page = f.act("line", &line(SECRET, "wrong")).await;
    assert!(page.contains("LINE 不接受這個 channel access token"));
    assert!(f.page("setup").await.contains("連結 LINE 官方帳號"));
    let page = f.act("line", &line(SECRET, &format!(" {TOKEN}\n"))).await;
    assert!(page.contains("取得公開網址"));
    assert!(page.contains("&#60;b&#62;Pigeon") && !page.contains("<b>Pigeon"));

    // Closing the browser changes nothing: another session goes on here.
    let login = f.http.get(f.link().await).send().await.unwrap();
    let cookie = login.headers()["set-cookie"].to_str().unwrap();
    let again = f
        .get("setup")
        .header("cookie", cookie.split(';').next().unwrap());
    let again = again.send().await.unwrap().text().await.unwrap();
    assert!(again.contains("取得公開網址"));

    f.act("public", &[("kind", "quick"), ("port", "0")]).await;
    let page = f.wait_for("setup", OTHER_WEBHOOK).await;
    assert!(page.contains("改用這台電腦"));
    assert_eq!(f.line.lock().unwrap().webhook, OTHER_WEBHOOK);
    f.act("replace-webhook", &[("current", OTHER_WEBHOOK)])
        .await;
    f.wait_for("setup", "配對你的 LINE 帳號").await;
    let webhook = f.line.lock().unwrap().webhook.clone();
    assert_eq!(webhook, "https://fake.example/line/webhook");
    assert!(f.page("settings").await.contains(OTHER_WEBHOOK));

    assert_eq!(f.say("me", "PRIVATE-too-early").await, 200);
    f.pair("me").await;
    f.wait_for("setup", "設定完成").await;
    f.reply_with("配對完成").await;
    assert_eq!(f.say("me", "PRIVATE-<script>alert(1)</script>").await, 200);
    f.reply_with("PRIVATE-<script>").await;

    let home = f.get("").header("cookie", &f.cookie).send().await.unwrap();
    assert_eq!(home.headers()["location"], "status");
    let page = f.wait_for("status", "完成").await;
    assert!(page.contains("PRIVATE-&#60;script&#62;"));
    let details = f.page("run?id=1").await;
    assert!(details.contains("PRIVATE-&#60;script&#62;"));

    // Secrets never come back, wherever one looks.
    for path in PAGES
        .into_iter()
        .filter(|p| !p.is_empty() && *p != "nothing")
    {
        let page = f.page(path).await;
        assert!(!page.is_empty());
        assert!(!page.contains(SECRET) && !page.contains(TOKEN), "{path}");
        assert!(!page.contains("alert(1)</script>"), "{path}");
        assert!(!page.contains("PRIVATE-too-early"), "{path}");
    }
    assert!(f.page("settings").await.contains("••••••••"));
    for file in std::fs::read_dir(f.dir.path()).unwrap() {
        let path = file.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            for secret in [SECRET, TOKEN, "PRIVATE-too-early"] {
                let found = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
                assert!(!found, "{secret} in {}", path.display());
            }
        }
    }
    let log = String::from_utf8(LOG.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("run ended"), "{log}");
    assert!(!log.contains("PRIVATE") && !log.contains(SECRET), "{log}");
    assert!(!log.contains(&f.key) && !log.contains(&f.cookie));
}

#[tokio::test]
async fn a_folder_is_chosen_without_typing_its_path() {
    let f = Fixture::new(None, keychain()).await;
    let page = f.begin().await;
    assert!(page.contains("href=\"folders?path=\""));
    // Without a path it starts somewhere useful.
    assert!(f.page("folders?path=").await.contains("使用這個資料夾"));

    // The way through the pages, only with what they contain.
    let link = |page: &str, text: &str| {
        let before = page.split_once(&format!(">{text}</a>")).unwrap().0;
        let link = before.rsplit_once("href=\"").unwrap().1;
        link.trim_end_matches('"').replace("&amp;", "&")
    };
    let chosen = |page: &str| {
        let after = page.split_once("name=\"path\" value=\"").unwrap().1;
        after.split_once('"').unwrap().0.to_string()
    };
    let odd = "a b+c&d=#%41 資料";
    std::fs::create_dir_all(f.dir.path().join(odd).join("inner")).unwrap();
    std::fs::create_dir(f.dir.path().join(".dotted")).unwrap();
    let root = f.dir.path().to_str().unwrap();
    let encoded: String = root.bytes().map(|b| format!("%{b:02x}")).collect();
    let page = f.page(&format!("folders?path={encoded}")).await;
    assert!(!page.contains(".dotted"));
    let all = f.page(&link(&page, "顯示 1 個隱藏的資料夾")).await;
    assert!(all.contains(".dotted"));
    let page = f.page(&link(&page, "a b+c&#38;d=#%41 資料")).await;
    let page = f.page(&link(&page, "inner")).await;
    assert!(chosen(&page).ends_with("inner"));
    let page = f.page(&link(&page, "↑ 上一層")).await;

    let parent = f.dir.path().join(odd);
    let parent = parent.to_str().unwrap();
    assert_eq!(chosen(&page).replace("&#38;", "&"), parent);
    let new = |name| [("parent", parent), ("name", name)];
    let page = f.act("new-folder", &new("../outside")).await;
    assert!(page.contains("請填入資料夾名稱") && page.contains("value=\"../outside\""));
    assert!(!f.dir.path().join("outside").exists());
    let page = f.act("new-folder", &new("inner")).await;
    assert!(page.contains("已經有同名的"));
    let page = f.act("new-folder", &new("<新的>")).await;
    assert!(page.contains("請填入資料夾名稱"));
    let page = f.act("new-folder", &new("新的")).await;
    assert!(page.contains("已建立資料夾") && chosen(&page).ends_with("新的"));

    // Choosing leads to the explanation, not around it.
    let made = f.dir.path().join(odd).join("新的");
    let made = made.to_str().unwrap();
    let page = f.act("working-dir", &[("path", made)]).await;
    assert!(page.contains("會自動執行"));
    assert!(f.engine.overview().await.unwrap().working_dir.is_none());
    f.act("working-dir", &[("path", made), ("confirmed", "yes")])
        .await;
    let set = f.engine.overview().await.unwrap().working_dir;
    assert_eq!(set.as_deref(), Some(made));
}

#[tokio::test]
async fn starting_at_sign_in_is_off_until_the_owner_turns_it_on() {
    let f = Fixture::new(None, keychain()).await;
    let page = f.page("settings").await;
    let switch = |on: bool| format!("aria-checked=\"{on}\" aria-labelledby=\"autostart-name\"");
    assert!(page.contains(&switch(false)));
    let page = f.act("autostart", &[("autostart", "on")]).await;
    assert!(page.contains("下次登入電腦時") && page.contains(&switch(true)));
    let page = f.act("autostart", &[("autostart", "off")]).await;
    assert!(page.contains("已關閉自動啟動") && page.contains(&switch(false)));

    // Another copy turned it on.
    let place = f.dir.path().join("autostart");
    let other = Autostart::for_test(f.dir.path().join("other"), place);
    other.enable().unwrap();
    let page = f.page("settings").await;
    assert!(page.contains("另一份 homepigeon") && page.contains("改用這一份"));
    // Neither on nor off.
    assert!(!page.contains(&switch(true)) && !page.contains(&switch(false)));
    let page = f.act("autostart", &[("autostart", "on")]).await;
    assert!(page.contains(&switch(true)));
    assert_eq!(other.state().unwrap(), homepigeon_autostart::State::Other);
}

#[tokio::test]
async fn only_our_command_can_end_the_broker() {
    let f = Fixture::new(None, keychain()).await;
    let ask = || f.post("end", &[]);
    for refused in [
        ask(),
        ask().bearer_auth("wrong"),
        ask()
            .header("cookie", &f.cookie)
            .header("origin", &f.origin),
        ask().bearer_auth(&f.key).header("origin", &f.origin),
    ] {
        assert_eq!(refused.send().await.unwrap().status(), 401);
    }
    assert!(!f.shutdown.is_cancelled());
    let response = ask().bearer_auth(&f.key).send().await.unwrap();
    assert_eq!(response.status(), 202);
    assert!(f.shutdown.is_cancelled());
}

#[tokio::test]
async fn trouble_with_the_public_url_is_explained() {
    let f = Fixture::with_tunnel(None, keychain(), Arc::new(DeadTunnel)).await;
    f.begin().await;
    let work = f.dir.path().to_str().unwrap().to_string();
    f.act("working-dir", &[("path", &work), ("confirmed", "yes")])
        .await;
    f.act(
        "line",
        &[("channel_secret", SECRET), ("access_token", TOKEN)],
    )
    .await;
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    f.act("public", &[("kind", "quick"), ("port", &port)]).await;
    f.wait_for("setup", &format!("無法使用連接埠 {port}")).await;

    // Another port helps at once. The setup stays here and offers other ways.
    f.act("public", &[("kind", "quick"), ("port", "0")]).await;
    let page = f.wait_for("setup", "離線：it is dead").await;
    assert!(page.contains("請改用自己的 Cloudflare Tunnel 或自備網址"));
    let page = f.page("status").await;
    assert!(page.contains("離線：it is dead") && page.contains("會自動重試"));

    let named = |url, token| {
        [
            ("kind", "named"),
            ("url", url),
            ("token", token),
            ("port", "0"),
        ]
    };
    for (url, token, problem) in [
        ("http://x.example", "", "網址的格式"),
        ("https://x.example", "", "請填入 tunnel token"),
        (
            "https://x.example",
            "PRIVATE-x",
            "不是 cloudflared 的 tunnel token",
        ),
    ] {
        let page = f.act("public", &named(url, token)).await;
        assert!(page.contains(problem) && !page.contains("PRIVATE-x"));
    }
    let token = BASE64_STANDARD.encode(r#"{"a":"1","t":"2","s":"3"}"#);
    f.act("public", &named("https://x.example", &token)).await;
    let page = f
        .wait_for("setup", "hostname 指向 http://127.0.0.1:0")
        .await;
    assert!(page.contains("已儲存，留空則不變更") && !page.contains(&token));
}

#[tokio::test]
async fn the_webhook_address_leads_nowhere_else() {
    let f = Fixture::ready(None).await;
    let webhook = f.webhook().await;
    let prefix = f.url.strip_prefix(&f.origin).unwrap();
    for path in PAGES {
        for prefix in ["", prefix] {
            let request = f.http.get(format!("{webhook}{prefix}/{path}"));
            let response = request.header("cookie", &f.cookie).send().await;
            assert_eq!(response.unwrap().status(), 404, "{prefix}/{path}");
        }
    }
}

#[tokio::test]
async fn the_owner_decides_in_the_console() {
    let f = Fixture::ready(Some(request("request-1"))).await;
    f.say("me", "please").await;
    let page = f.wait_for("status", "echo PRIVATE-command").await;
    assert!(page.contains("停止這個工作"));
    let decide = |decision| [("id", "request-1"), ("decision", decision)];
    assert!(f.act("decide", &decide("allow")).await.contains("已允許。"));
    f.wait_for("run?id=1", "please (ran)").await;
    // It is delivered with the next free reply.
    f.say("me", "/status").await;
    f.reply_with("please (ran)").await;
    // Too late to change it.
    let page = f.act("decide", &decide("deny")).await;
    assert!(page.contains("已經決定或失效"));
    assert!(f.page("run?id=1").await.contains("已允許"));
}

#[tokio::test]
async fn the_owner_stops_a_run_and_erases_the_history() {
    let f = Fixture::ready(Some(request("request-1"))).await;
    f.say("me", "PRIVATE-old").await;
    f.wait_for("status", "停止這個工作").await;
    f.wait_for("status", "允許這一次").await;
    // A click on something that is gone stops nothing.
    let page = f.act("stop", &[("run", "99")]).await;
    assert!(page.contains("已經結束") && page.contains("允許這一次"));
    f.act("stop", &[("run", "1")]).await;
    let page = f.wait_for("run?id=1", "已停止。").await;
    assert!(page.contains("已失效，沒有執行"));

    let page = f.act("erase-history", &[]).await;
    assert!(page.contains("請先勾選確認") && page.contains("PRIVATE-old"));
    let page = f.act("erase-history", &[("confirmed", "yes")]).await;
    assert!(page.contains("沒有紀錄") && page.contains("自己保存的對話不受影響"));
}

#[tokio::test]
async fn unpairing_and_another_account_end_the_access() {
    let f = Fixture::ready(None).await;
    let page = f.act("unpair", &[]).await;
    assert!(page.contains("請先勾選確認"));
    f.act("unpair", &[("confirmed", "yes")]).await;
    f.wait_for("setup", "配對你的 LINE 帳號").await;
    f.pair("me").await;
    f.wait_for("setup", "設定完成").await;

    // The same account with new credentials keeps the pairing.
    let line = [("channel_secret", SECRET), ("access_token", TOKEN)];
    f.act("line", &line).await;
    f.wait_for("setup", "設定完成").await;
    f.line.lock().unwrap().bot = "bot-2";
    f.act("line", &line).await;
    f.wait_for("setup", "配對你的 LINE 帳號").await;
}

#[tokio::test]
async fn without_a_keychain_nothing_is_saved_before_the_owner_agrees() {
    let f = Fixture::new(None, Err(SecretError::Unavailable("none"))).await;
    f.begin().await;
    let work = f.dir.path().to_str().unwrap().to_string();
    f.act("working-dir", &[("path", &work), ("confirmed", "yes")])
        .await;
    let line = [("channel_secret", SECRET), ("access_token", TOKEN)];
    let page = f.act("line", &line).await;
    assert!(page.contains("連結 LINE 官方帳號"));
    let file = f.dir.path().join("secrets.json");
    assert!(!file.exists());
    if cfg!(target_os = "linux") {
        assert!(page.contains("沒有加密"));
        let page = f.act("secrets-file", &[]).await;
        assert!(page.contains("請先勾選確認"));
        assert!(!file.exists());
        f.act("secrets-file", &[("confirmed", "yes")]).await;
        assert!(f.act("line", &line).await.contains("取得公開網址"));
        assert!(file.exists());
    } else {
        assert!(page.contains("無法使用系統的金鑰儲存區") && !page.contains("沒有加密"));
        let page = f.act("secrets-file", &[("confirmed", "yes")]).await;
        assert!(page.contains("使用系統的金鑰儲存區"));
    }
}

/// Can be installed and signed in while it is in use.
struct Growing {
    probe: Mutex<Result<(), AgentError>>,
    probes: Mutex<u32>,
    /// How the next sign-in ends. Without one, it waits.
    sign_in: watch::Sender<Option<bool>>,
}

impl Growing {
    fn new(problem: AgentError) -> Arc<Self> {
        Arc::new(Self {
            probe: Mutex::new(Err(problem)),
            probes: Mutex::default(),
            sign_in: watch::Sender::new(None),
        })
    }

    fn now(&self, probe: Result<(), AgentError>) {
        *self.probe.lock().unwrap() = probe;
    }
}

#[async_trait]
impl Agent for Growing {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        *self.probes.lock().unwrap() += 1;
        self.probe.lock().unwrap().clone().map(|()| AgentInfo {
            program: "/fake/agent".into(),
            version: "9.9.9".into(),
        })
    }

    async fn run(
        &self,
        _: RunRequest,
        _: Arc<dyn RunHost>,
        _: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        Err(AgentError::NotSignedIn)
    }

    async fn sign_in(&self, cancel: CancellationToken) -> Result<(), AgentError> {
        let mut end = self.sign_in.subscribe();
        let end = tokio::select! {
            end = end.wait_for(Option::is_some) => end.unwrap().unwrap(),
            () = cancel.cancelled() => return Err(AgentError::Cancelled),
        };
        self.sign_in.send_replace(None);
        if !end {
            return Err(AgentError::NotSignedIn);
        }
        self.now(Ok(()));
        Ok(())
    }
}

#[tokio::test]
async fn nothing_is_checked_before_an_agent_is_chosen() {
    let agent = Growing::new(AgentError::NotFound);
    let f = Fixture::with(agent.clone(), keychain(), Arc::new(DeadTunnel)).await;
    for _ in 0..3 {
        let page = f.page("setup").await;
        assert!(page.contains("value=\"claude\"") && page.contains("value=\"codex\""));
        assert!(!page.contains("金鑰儲存區") && !page.contains("檢查這台電腦"));
    }
    f.page("settings").await;
    assert_eq!(*agent.probes.lock().unwrap(), 0);
    let page = f.act("sign-in", &[("action", "start")]).await;
    assert!(page.contains("請先選擇 agent"));

    // The choice can be taken back.
    f.act("choose-agent", &[("kind", "codex")]).await;
    let page = f.wait_for("setup", "還沒有安裝").await;
    assert!(page.contains("chatgpt.com/codex/install") && !page.contains("claude.ai"));
    let page = f.act("choose-agent", &[("kind", "")]).await;
    assert!(page.contains("value=\"claude\""));
    f.act("choose-agent", &[("kind", "claude")]).await;
    let page = f.wait_for("setup", "還沒有安裝").await;
    assert!(page.contains("claude.ai/install") && !page.contains("chatgpt.com/codex"));
}

#[tokio::test]
async fn the_setup_leads_through_the_installation_and_the_sign_in() {
    let agent = Growing::new(AgentError::NotFound);
    let f = Fixture::with(agent.clone(), keychain(), Arc::new(DeadTunnel)).await;
    f.act("choose-agent", &[("kind", "claude")]).await;
    // What comes later is not shown yet.
    let page = f.wait_for("setup", "還沒有安裝").await;
    assert!(!page.contains("登入 Claude Code") && !page.contains("金鑰儲存區"));
    assert!(!page.contains("value=\"continue\"") && !page.contains("value=\"skip\""));
    let page = f.act("environment", &[("action", "continue")]).await;
    assert!(page.contains("檢查還沒完成") && page.contains("檢查這台電腦"));
    f.act("environment", &[("action", "skip")]).await;
    assert_eq!(f.state().await["level"], "setup");

    // Noticed by just looking at the page.
    agent.now(Err(AgentError::NotSignedIn));
    let page = f.wait_for("setup", "尚未登入").await;
    assert!(page.contains("value=\"start\"") && page.contains("claude auth login"));
    assert!(!page.contains("金鑰儲存區"));

    let page = f.act("sign-in", &[("action", "start")]).await;
    assert!(page.contains("請在瀏覽器完成登入") && page.contains("value=\"cancel\""));
    // A second click does not start a second one.
    f.act("sign-in", &[("action", "start")]).await;
    let page = f.act("sign-in", &[("action", "cancel")]).await;
    assert!(!page.contains("登入沒有完成"));
    f.wait_for("setup", "value=\"start\"").await;

    f.act("sign-in", &[("action", "start")]).await;
    agent.sign_in.send_replace(Some(false));
    f.wait_for("setup", "登入沒有完成").await;
    f.act("sign-in", &[("action", "start")]).await;
    agent.sign_in.send_replace(Some(true));
    f.wait_for("setup", "已登入").await;
    let page = f.finish_check().await;
    assert!(page.contains("9.9.9") && page.contains("已登入"));
    let page = f.act("environment", &[("action", "continue")]).await;
    assert!(page.contains("選擇工作目錄"));
}

#[tokio::test]
async fn a_problem_that_can_wait_stops_the_check_until_it_is_skipped() {
    let secrets = Err(SecretError::Unavailable("none"));
    let f = Fixture::with(
        Arc::new(FakeAgent::default()),
        secrets,
        Arc::new(DeadTunnel),
    )
    .await;
    f.act("choose-agent", &[("kind", "claude")]).await;
    let page = f.wait_for("setup", "value=\"skip\"").await;
    assert!(page.contains("金鑰儲存區") && !page.contains("連線到 LINE"));
    assert!(!page.contains("value=\"continue\""));
    // It is still there.
    f.act("environment", &[("action", "check")]).await;
    f.wait_for("setup", "value=\"skip\"").await;
    let page = f.finish_check().await;
    assert!(page.contains("已略過：") && page.contains("連線到 LINE"));
}

#[tokio::test]
async fn another_agent_starts_a_new_conversation() {
    const NOTE: &str = "工作目錄或 agent 已變更";
    let f = Fixture::ready(None).await;
    f.say("me", "one").await;
    f.reply_with("one").await;
    let page = f.act("choose-agent", &[("kind", "codex")]).await;
    assert!(!page.contains("配對你的 LINE 帳號"));
    // It works already, so there is nothing to set up.
    f.wait_for("setup", "設定完成").await;
    let page = f.page("settings").await;
    assert!(page.contains("<strong>Codex</strong> <span class=\"used\">使用中"));
    for (text, new) in [("two", true), ("three", false)] {
        f.say("me", text).await;
        f.reply_with(text).await;
        let replies = f.line.lock().unwrap().replies.clone();
        let reply = replies.iter().find(|reply| reply.contains(text)).unwrap();
        assert_eq!(reply.contains(NOTE), new, "{reply}");
    }
}

#[tokio::test]
async fn the_desktop_app_learns_what_to_show() {
    let f = Fixture::ready(None).await;
    let mut state = f.state().await;
    for _ in 0..100 {
        if state["level"] == "ok" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        state = f.state().await;
    }
    assert_eq!(state, json!({ "level": "ok", "text": "已連線" }));
    // Only for its holder of the key.
    let request = f.post("state", &[]).header("cookie", &f.cookie);
    let response = request.header("origin", &f.origin).send().await.unwrap();
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn the_buttons_in_the_chat_work_like_the_commands() {
    let f = Fixture::ready(None).await;
    f.reply_with("配對完成").await;
    let menus = f.line.lock().unwrap().menus.clone();
    // Nothing happens at LINE before the owner asks for it.
    let page = f.page("rich-menu").await;
    assert!(page.contains("查不到使用中的圖文選單") && page.contains("Official Account Manager"));
    // The script would load it, and so ask LINE, again and again.
    assert!(!page.contains("data-live") && !page.contains("value=\"remove\""));
    assert!(menus.lock().changes.is_empty());

    let page = f.act("rich-menu", &[("action", "install")]).await;
    assert!(page.contains("圖文選單已啟用") && page.contains("正在使用 homepigeon 的圖文選單。"));
    let taps: Vec<String> = {
        let line = menus.lock();
        let areas = line.menus[0].definition["areas"].as_array().unwrap();
        let text = |area: &Value| area["action"]["text"].as_str().unwrap().to_string();
        areas.iter().map(text).collect()
    };
    // LINE sends the text of the button as a message. A stranger gets nothing.
    for tap in &taps {
        assert_eq!(f.say("stranger", tap).await, 200);
    }
    let mut expected = 1;
    for (tap, answer) in taps
        .iter()
        .zip(["已開始新的對話", "沒有執行中的工作。", "排隊中："])
    {
        assert_eq!(f.say("me", tap).await, 200);
        f.reply_with(answer).await;
        expected += 1;
        assert_eq!(f.line.lock().unwrap().replies.len(), expected, "{tap}");
    }

    let page = f.act("rich-menu", &[("action", "remove")]).await;
    assert!(page.contains("已關閉圖文選單") && page.contains("查不到使用中的圖文選單"));
    assert!(menus.ids().is_empty());
}

#[tokio::test]
async fn trouble_with_the_menu_does_not_stop_the_messages() {
    let f = Fixture::new(None, keychain()).await;
    assert!(f.page("rich-menu").await.contains("請先連結 LINE"));
    let f = Fixture::ready(None).await;
    let menus = f.line.lock().unwrap().menus.clone();

    menus.lock().refuse = Some(("POST /v2/bot/richmenu", 429));
    let page = f.act("rich-menu", &[("action", "install")]).await;
    assert!(page.contains("每小時") && page.contains("啟用圖文選單"));
    menus.lock().refuse = Some(("GET", 500));
    let page = f.page("rich-menu").await;
    assert!(page.contains("LINE 回報錯誤") && page.contains("不影響收發訊息"));
    assert_eq!(f.say("me", "still there?").await, 200);
    f.reply_with("still there?").await;
    menus.lock().refuse = None;

    // Someone else's menu stays until the owner agrees.
    menus.add_foreign("shop", "<i>Shop</i>");
    let page = f.page("rich-menu").await;
    assert!(page.contains("&#60;i&#62;Shop") && page.contains("name=\"replace\" value=\"shop\""));
    let install = [("action", "install"), ("replace", "shop")];
    let page = f.act("rich-menu", &install).await;
    assert!(page.contains("再確認一次"));
    assert_eq!(menus.lock().default.as_deref(), Some("shop"));
    let agreed = [install[0], install[1], ("confirmed", "yes")];
    let page = f.act("rich-menu", &agreed).await;
    assert!(page.contains("正在使用 homepigeon 的圖文選單。"));
    assert!(menus.ids().contains(&"shop".to_string()));
}

/// What the script replaces when it changes, by its id.
fn part<'a>(page: &'a str, id: &str) -> &'a str {
    let (_, rest) = page.split_once(&format!("id=\"{id}\"")).unwrap();
    rest.split("data-live").nth(1).unwrap()
}

/// The ids of the settings, and whether they are unfolded.
fn is_open(page: &str, item: &str) -> bool {
    let (_, rest) = page.split_once(&format!("id=\"{item}\"")).unwrap();
    let (_, rest) = rest.split_once("<details").unwrap();
    rest.starts_with(" open>")
}

const FOLDED: [&str; 5] = ["working-dir", "public", "agent", "line", "pairing"];

#[tokio::test]
async fn the_settings_show_everything_before_anything_is_unfolded() {
    let f = Fixture::ready(None).await;
    for path in ["settings", "settings?open=", "settings?open=nothing%22%3E"] {
        let page = f.page(path).await;
        assert!(!FOLDED.iter().any(|item| is_open(&page, item)), "{path}");
        assert!(!page.contains("nothing"));
    }
    for item in FOLDED {
        let page = f.page(&format!("settings?open={item}#{item}")).await;
        for other in FOLDED {
            assert_eq!(is_open(&page, other), other == item, "{item}: {other}");
        }
    }
    let page = f.wait_for("settings", "臨時網址，已連線").await;
    let mut rest = page.as_str();
    for text in [
        "<h2>一般</h2>",
        "工作目錄</strong>",
        f.dir.path().to_str().unwrap(),
        "公開網址</strong>",
        "自動啟動</strong>",
        "<h2>Agents</h2>",
        "Claude Code</strong> <span class=\"used\">使用中",
        "已登入",
        "Codex</strong>",
        "<h2>LINE</h2>",
        "憑證</strong>",
        "@pigeon",
        "配對</strong>",
        "已配對一個 LINE 帳號",
        "圖文選單</strong>",
        "主動通知</strong>",
    ] {
        rest = rest.split_once(text).unwrap_or_else(|| panic!("{text}")).1;
    }
}

#[tokio::test]
async fn a_mistake_is_shown_where_it_was_made() {
    let f = Fixture::ready(None).await;
    let form = |url, token, port| {
        let kind = ("kind", "named");
        [kind, ("url", url), ("token", token), ("port", port)]
    };
    let wrong = |page: &str, field: &str| {
        let marked = page.matches("aria-invalid").count() == 1;
        marked && page.contains(&format!("aria-describedby=\"wrong-{field}\""))
    };
    let page = f
        .act("public", &form("bot.example", "PRIVATE-t", "7"))
        .await;
    assert!(is_open(&page, "public") && wrong(&page, "url"));
    assert!(page.contains("value=\"named\" checked") && page.contains("value=\"bot.example\""));
    assert!(page.contains("value=\"7\"") && !page.contains("PRIVATE-t"));
    // It is shown once.
    assert!(!f.page("settings").await.contains("aria-invalid"));
    let mistake = form("https://x.example", "PRIVATE-t", "7");
    let page = f.act("public", &mistake).await;
    assert!(wrong(&page, "token") && !page.contains("PRIVATE-t"));
    let page = f.act("public", &form("https://x.example", "", "x")).await;
    assert!(wrong(&page, "port"));

    let line = |secret, token| [("channel_secret", secret), ("access_token", token)];
    let page = f.act("line", &line("PRIVATE-s", TOKEN)).await;
    assert!(is_open(&page, "line") && wrong(&page, "channel_secret"));
    assert!(!page.contains("PRIVATE-s") && !page.contains(TOKEN));
    let page = f.act("line", &line(SECRET, "PRIVATE-wrong")).await;
    assert!(wrong(&page, "access_token") && !page.contains("PRIVATE-wrong"));
    let page = f.act("working-dir", &[("path", "relative/<dir>")]).await;
    assert!(is_open(&page, "working-dir") && wrong(&page, "path"));
    assert!(page.contains("value=\"relative/&#60;dir&#62;\""));
    let page = f.act("agent", &[("program", "relative")]).await;
    assert!(is_open(&page, "agent") && wrong(&page, "program"));

    // What worked is confirmed there, and needs no form any more.
    let page = f.act("line", &line(SECRET, TOKEN)).await;
    assert!(!is_open(&page, "line"));
    let own = page.split_once("id=\"line\"").unwrap().1;
    let own = own.split_once("id=\"pairing\"").unwrap().0;
    assert!(own.contains("已連結官方帳號「"));
    let page = f.act("push", &[("push", "approvals")]).await;
    assert!(page.contains("value=\"approvals\" selected"));
    assert!(
        page.split_once("id=\"push\"")
            .unwrap()
            .1
            .contains("已儲存通知設定")
    );
}

#[tokio::test]
async fn the_page_and_the_icon_agree_on_how_things_are() {
    let f = Fixture::with_tunnel(None, keychain(), Arc::new(DeadTunnel)).await;
    let page = f.page("status").await;
    assert!(page.contains("還有設定沒有完成") && page.contains("href=\"setup\""));
    assert_eq!(f.state().await["level"], "setup");

    let tunnel = Arc::new(Fragile(watch::Sender::new(false)));
    let f = Fixture::ready_with(Some(request("request-1")), tunnel.clone()).await;
    f.wait_for("status", "已連線，等你傳訊息").await;
    assert_eq!(f.state().await["text"], "已連線");
    f.say("me", "please").await;
    let page = f.wait_for("status", "Claude Code 等你決定").await;
    assert_eq!(f.state().await["text"], "有操作等待你決定");
    assert!(!part(&page, "now-live").contains("<button"));

    // Only the time goes on, so the buttons stay as they are.
    f.wait_for("status", "已執行 1 秒").await;
    let later = f.wait_for("status", "已執行 2 秒").await;
    for id in ["approvals-live", "run-live"] {
        assert!(part(&page, id).contains("<button"));
        assert_eq!(part(&page, id), part(&later, id), "{id}");
    }

    // Trouble is not hidden by the question.
    tunnel.0.send_replace(true);
    let page = f.wait_for("status", "離線：it broke").await;
    assert!(page.contains("Claude Code 等你決定") && page.contains("允許這一次"));
    assert!(part(&page, "now-live").contains("<li class=\"bad\">"));
    tunnel.0.send_replace(false);
    f.act("decide", &[("id", "request-1"), ("decision", "deny")])
        .await;
    f.wait_for("status", "已連線，等你傳訊息").await;
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    f.act("public", &[("kind", "quick"), ("port", &port)]).await;
    let page = f.wait_for("status", "無法使用連接埠").await;
    assert_eq!(f.state().await["text"], "公開網址需要處理");
    // One cause, one station.
    let now = part(&page, "now-live");
    assert!(now.contains("現在收不到 LINE 的訊息"));
    assert_eq!(now.matches("<li class=\"bad\">").count(), 1, "{now}");
    assert!(now.contains("</span><strong>公開網址</strong><span class=\"state\">需要處理"));
    assert!(page.contains("href=\"settings?open=public#public\""));
}

#[tokio::test]
async fn the_settings_ask_line_about_the_menu_only_once() {
    let f = Fixture::ready(None).await;
    let menus = f.line.lock().unwrap().menus.clone();
    // Not with the page, which works without LINE and without the script.
    menus.lock().refuse = Some(("GET", 500));
    for _ in 0..3 {
        let page = f.page("settings").await;
        assert!(
            page.contains("data-load=\"rich-menu-row\"") && page.contains("href=\"rich-menu\"")
        );
        assert!(!page.contains("LINE 回報錯誤"));
    }
    let row = f.page("rich-menu-row").await;
    assert!(row.contains("無法取得狀態：LINE 回報錯誤") && !row.contains("role=\"switch\""));
    menus.lock().refuse = None;

    let row = f.page("rich-menu-row").await;
    assert!(row.contains("aria-checked=\"false\"") && row.contains("Official Account Manager"));
    assert!(!row.contains("data-live") && !row.contains("<html"));
    let from = ("from", "settings");
    let page = f.act("rich-menu", &[("action", "install"), from]).await;
    assert!(page.contains("<h1>設定</h1>") && page.contains("圖文選單已啟用"));
    let row = f.page("rich-menu-row").await;
    assert!(row.contains("aria-checked=\"true\"") && !row.contains("舊版"));

    // Made by an older version.
    let name = {
        let mut line = menus.lock();
        let name = line.menus[0].definition["name"]
            .as_str()
            .unwrap()
            .to_string();
        line.menus[0].definition["name"] = json!(format!("{name}-old"));
        name
    };
    let row = f.page("rich-menu-row").await;
    assert!(row.contains("aria-checked=\"true\"") && row.contains("舊版"));
    menus.lock().menus[0].definition["name"] = json!(name);

    // Another service took over, and ours is left.
    menus.add_foreign("shop", "<i>Shop</i>");
    let row = f.page("rich-menu-row").await;
    assert!(row.contains("aria-checked=\"false\"") && row.contains("&#60;i&#62;Shop"));
    assert!(row.contains("還留著") && row.contains("value=\"shop\""));
    menus.lock().other_tool = true;
    menus.lock().default = None;
    let row = f.page("rich-menu-row").await;
    assert!(row.contains("其他工具") && row.contains("aria-checked=\"false\""));
}
