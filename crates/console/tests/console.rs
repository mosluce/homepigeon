//! Uses the console the way a browser does, with everything outside this
//! process replaced.

#[path = "../../channel-line/tests/fake_menus/mod.rs"]
mod fake_menus;

use std::{
    collections::HashMap,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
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
        Agent, AgentError, AgentInfo, ApprovalId, ApprovalRequest, Confinement, NoSandbox, RunHost,
        RunOutcome, RunRequest,
    },
    sensitive::Sensitive,
    testing::{FakeAgent, FakeTunnel},
    tunnel::{Tunnel, TunnelError, TunnelStatus},
};
use homepigeon_engine::{Engine, Fakes};
use homepigeon_store::{
    Scope, Store,
    secrets::{SecretError, SecretName, SecretStore},
};
use reqwest::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::{net::TcpListener, sync::watch};
use tokio_util::sync::CancellationToken;

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "PRIVATE-access-token";
/// Of the second official account.
const SECOND_SECRET: &str = "fedcba9876543210fedcba9876543210";
const SECOND_TOKEN: &str = "PRIVATE-second-token";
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
struct Memory {
    secrets: Mutex<HashMap<String, Sensitive<String>>>,
    /// It cannot delete anything.
    stuck: Mutex<bool>,
    /// What is stored now is deleted by something else at once.
    lossy: Mutex<bool>,
}

impl SecretStore for Memory {
    fn get(&self, name: &SecretName) -> Result<Option<Sensitive<String>>, SecretError> {
        Ok(self.secrets.lock().unwrap().get(&name.key()).cloned())
    }

    fn set(&self, name: &SecretName, value: &Sensitive<String>) -> Result<(), SecretError> {
        let mut secrets = self.secrets.lock().unwrap();
        if *self.lossy.lock().unwrap() {
            secrets.remove(&name.key());
        } else {
            secrets.insert(name.key(), value.clone());
        }
        Ok(())
    }

    fn delete(&self, name: &SecretName) -> Result<(), SecretError> {
        if *self.stuck.lock().unwrap() {
            return Err(SecretError::Unavailable("stuck"));
        }
        self.secrets.lock().unwrap().remove(&name.key());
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

/// LINE's side of one official account.
struct Line {
    webhook: String,
    bot: &'static str,
    name: &'static str,
    /// LINE does not accept its token any more.
    refused: bool,
    replies: Vec<String>,
    menus: fake_menus::FakeMenus,
}

type Shared = Arc<Mutex<Line>>;
type Lines = [Shared; 2];

/// The one that the token is for.
fn line_of(lines: &Lines, headers: &HeaderMap) -> Option<Shared> {
    let authorization = &headers["authorization"];
    let of = |token: &str| authorization == format!("Bearer {token}").as_str();
    let line = lines[[TOKEN, SECOND_TOKEN].into_iter().position(of)?].clone();
    let refused = line.lock().unwrap().refused;
    (!refused).then_some(line)
}

type Answer = (StatusCode, Json<Value>);

fn at_line(lines: &Lines, headers: &HeaderMap, work: impl FnOnce(&mut Line) -> Value) -> Answer {
    match line_of(lines, headers) {
        Some(line) => (StatusCode::OK, Json(work(&mut line.lock().unwrap()))),
        None => (StatusCode::UNAUTHORIZED, Json(json!({ "message": "no" }))),
    }
}

async fn start_line(lines: Lines) -> String {
    async fn info(State(lines): State<Lines>, headers: HeaderMap) -> Answer {
        at_line(
            &lines,
            &headers,
            |line| json!({ "userId": line.bot, "basicId": "@pigeon", "displayName": line.name }),
        )
    }
    async fn endpoint(State(lines): State<Lines>, headers: HeaderMap) -> Answer {
        at_line(
            &lines,
            &headers,
            |line| json!({ "endpoint": line.webhook, "active": true }),
        )
    }
    async fn set_endpoint(
        State(lines): State<Lines>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Answer {
        at_line(&lines, &headers, |line| {
            line.webhook = body["endpoint"].as_str().unwrap().into();
            json!({})
        })
    }
    async fn reply(
        State(lines): State<Lines>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Answer {
        at_line(&lines, &headers, |line| {
            line.replies.push(body["messages"].to_string());
            json!({})
        })
    }
    // Only the first account has menus.
    let menus = lines[0].lock().unwrap().menus.router();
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
        .with_state(lines)
        .merge(menus);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

struct Fixture {
    dir: tempfile::TempDir,
    line: Shared,
    /// Of the official account that is linked last.
    second: Shared,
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
        Self::with_agents([agent.clone(), agent], secrets, tunnel).await
    }

    /// Claude Code, and then Codex.
    async fn with_agents(
        agents: [Arc<dyn Agent>; 2],
        secrets: Result<Arc<dyn SecretStore>, SecretError>,
        tunnel: Arc<dyn Tunnel>,
    ) -> Self {
        LazyLock::force(&LOG);
        let [line, second] = [("bot-1", "<b>Pigeon</b>"), ("bot-2", "<i>Crow</i>")];
        let [line, second] = [line, second].map(|(bot, name)| {
            Arc::new(Mutex::new(Line {
                webhook: String::new(),
                bot,
                name,
                refused: false,
                replies: Vec::new(),
                menus: Default::default(),
            }))
        });
        let fakes = Fakes {
            line_api: start_line([line.clone(), second.clone()]).await,
            secrets,
            agents,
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
            second,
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
        f.set_up().await;
        f
    }

    async fn set_up(&self) {
        let f = self;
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
    }

    /// Adds an agent that works in the data directory.
    async fn add(&self, name: &str, kind: &str) -> String {
        let work = self.dir.path().to_str().unwrap();
        let form = [
            ("name", name),
            ("kind", kind),
            ("path", work),
            ("confirmed", "yes"),
        ];
        self.act("working-dir", &form).await
    }

    /// The id of an official account.
    async fn id(&self, line: &Shared) -> String {
        let bot = line.lock().unwrap().bot;
        let o = self.engine.overview().await.unwrap();
        let found = o.accounts.iter().find(|l| l.account.user_id == bot);
        found.expect("the account is linked").id().into()
    }

    /// Like `act`, with a form of the first account.
    async fn act_in(&self, path: &str, form: &[(&str, &str)]) -> String {
        self.act_for(&self.line, path, form).await
    }

    async fn act_for(&self, line: &Shared, path: &str, form: &[(&str, &str)]) -> String {
        let id = self.id(line).await;
        let mut form = form.to_vec();
        form.push(("account", &id));
        self.act(path, &form).await
    }

    async fn pair(&self, user: &str) {
        self.pair_with(&self.line, user).await;
    }

    async fn code(&self, line: &Shared) -> String {
        let start = [("action", "start"), ("confirmed", "yes")];
        self.act_for(line, "pairing", &start).await;
        let id = self.id(line).await;
        let page = self.page(&format!("account?id={id}")).await;
        let code = page.split_once("<p class=\"code\">").unwrap().1;
        code.split_once("</p>").unwrap().0.into()
    }

    async fn pair_with(&self, line: &Shared, user: &str) {
        let code = self.code(line).await;
        assert_eq!(self.say_to(line, user, &code).await, 200);
    }

    /// Links the second account, and pairs it with `me`.
    async fn link_second(&self, agent: &str) {
        let page = self.act("line", &second_line(agent)).await;
        assert!(page.contains("已連結官方帳號"), "{page}");
        self.pair_with(&self.second, "me").await;
        self.replied(&self.second, "配對完成").await;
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
            // A run is there only shortly after the message was taken.
            let response = self.get(path).header("cookie", &self.cookie).send().await;
            let page = response.unwrap().text().await.unwrap();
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
            if let Some(address) = self.engine.overview().await.unwrap().listening {
                return format!("http://{address}");
            }
            assert!(since.elapsed() < Duration::from_secs(20));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn say(&self, user: &str, text: &str) -> u16 {
        self.say_to(&self.line, user, text).await
    }

    async fn say_to(&self, line: &Shared, user: &str, text: &str) -> u16 {
        let message = json!({ "id": "1", "type": "text", "text": text });
        self.event(line, user, json!({ "type": "message", "message": message }))
            .await
    }

    async fn tap(&self, user: &str, data: &str) -> u16 {
        let event = json!({ "type": "postback", "postback": { "data": data } });
        self.event(&self.line, user, event).await
    }

    /// Sends an event the way LINE does.
    async fn event(&self, line: &Shared, user: &str, mut event: Value) -> u16 {
        let bot = line.lock().unwrap().bot;
        let secret = if Arc::ptr_eq(line, &self.line) {
            SECRET
        } else {
            SECOND_SECRET
        };
        let id = self.id(line).await;
        let n = {
            let mut events = self.events.lock().unwrap();
            *events += 1;
            *events
        };
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
        for (name, value) in [
            ("mode", json!("active")),
            ("timestamp", json!(now)),
            ("webhookEventId", json!(format!("event-{n}"))),
            ("replyToken", json!(format!("reply-{n}"))),
            ("deliveryContext", json!({ "isRedelivery": false })),
            ("source", json!({ "type": "user", "userId": user })),
        ] {
            event[name] = value;
        }
        let body = json!({ "destination": bot, "events": [event] }).to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body.as_bytes());
        let signature = BASE64_STANDARD.encode(mac.finalize().into_bytes());
        let request = self
            .http
            .post(format!("{}/line/{id}/webhook", self.webhook().await))
            .header("x-line-signature", signature)
            .body(body);
        request.send().await.unwrap().status().as_u16()
    }

    async fn reply_with(&self, text: &str) {
        self.replied(&self.line, text).await;
    }

    async fn replied(&self, line: &Shared, text: &str) {
        let since = Instant::now();
        loop {
            let replies = line.lock().unwrap().replies.clone();
            if replies.iter().any(|reply| reply.contains(text)) {
                return;
            }
            let waited = since.elapsed();
            assert!(waited < Duration::from_secs(20), "{text:?}: {replies:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn second_line(agent: &str) -> [(&str, &str); 3] {
    [
        ("agent", agent),
        ("channel_secret", SECOND_SECRET),
        ("access_token", SECOND_TOKEN),
    ]
}

fn request(id: &str) -> ApprovalRequest {
    ApprovalRequest {
        id: ApprovalId::new(id),
        tool: "Bash".into(),
        input: Sensitive::new(r#"{"command":"echo PRIVATE-command"}"#.into()),
    }
}

const PAGES: [&str; 15] = [
    "",
    "setup",
    "status",
    "history",
    "run?id=1",
    "settings",
    "folders",
    "agent",
    "account",
    "add-account",
    "rich-menu",
    "rich-menu-row",
    "style.css",
    "live.js",
    "nothing",
];
const ACTIONS: [&str; 24] = [
    "choose-agent",
    "sign-in",
    "environment",
    "platform",
    "answer",
    "remove-agent",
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
    "remove-account",
    "rich-menu",
    "autostart",
    "decide",
    "ask-again",
    "yolo",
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
    f.act_in("replace-webhook", &[("current", OTHER_WEBHOOK)])
        .await;
    f.wait_for("setup", "配對你的 LINE 帳號").await;
    let webhook = f.line.lock().unwrap().webhook.clone();
    let id = f.id(&f.line).await;
    assert_eq!(webhook, format!("https://fake.example/line/{id}/webhook"));
    let account = f.page(&format!("account?id={id}")).await;
    assert!(account.contains(OTHER_WEBHOOK) && account.contains("只能配對你自己的 LINE 帳號"));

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
    let pages = PAGES.map(|path| match path {
        "account" | "rich-menu" | "rich-menu-row" => format!("{path}?id={id}"),
        path => path.to_string(),
    });
    for path in pages.iter().filter(|p| !p.is_empty() && *p != "nothing") {
        let page = f.page(path).await;
        assert!(!page.is_empty());
        assert!(!page.contains(SECRET) && !page.contains(TOKEN), "{path}");
        assert!(!page.contains("alert(1)</script>"), "{path}");
        assert!(!page.contains("PRIVATE-too-early"), "{path}");
    }
    assert!(account.contains("••••••••"));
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
    let new = |name| [("parent", parent), ("folder", name)];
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
    assert!(f.engine.overview().await.unwrap().agents.is_empty());
    f.act("working-dir", &[("path", made), ("confirmed", "yes")])
        .await;
    let set = f.engine.overview().await.unwrap().agents.remove(0);
    assert_eq!(
        (set.name.as_str(), set.kind.as_str()),
        ("Claude Code", "claude")
    );
    assert_eq!(set.working_dir.to_str(), Some(made));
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

/// Asks for permission in every run, each time with another id.
#[derive(Default)]
struct AskingAgent(AtomicUsize);

#[async_trait]
impl Agent for AskingAgent {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        FakeAgent::default().probe().await
    }

    async fn run(
        &self,
        run: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        let number = self.0.fetch_add(1, Ordering::Relaxed) + 1;
        let approval = Some(request(&format!("request-{number}")));
        FakeAgent { approval }.run(run, host, cancel).await
    }
}

#[tokio::test]
async fn what_was_allowed_in_line_can_be_ended_in_the_console() {
    let tunnel = FakeTunnel {
        public_url: "https://fake.example".into(),
    };
    let agent = Arc::new(AskingAgent::default());
    let f = Fixture::with(agent, keychain(), Arc::new(tunnel)).await;
    f.set_up().await;
    let work = f.dir.path().to_str().unwrap().to_string();
    let account = f.id(&f.line).await;
    let change = [
        ("agent", "1"),
        ("name", "Claude Code"),
        ("path", &work),
        ("confirmed", "yes"),
    ];
    let endings: [(&str, &[(&str, &str)]); 2] = [
        ("ask-again", &[("account", &account)]),
        ("working-dir", &change),
    ];
    let mut run = 0;
    for (action, form) in endings {
        run += 1;
        f.say("me", "please").await;
        // It cannot be started here.
        let page = f.wait_for("status", "允許這一次").await;
        assert!(!page.contains("都允許") && !page.contains("ask-again"));
        f.tap("me", &format!("allow-hour:request-{run}")).await;
        f.wait_for(&format!("run?id={run}"), "please (ran)").await;
        let page = f.page("status").await;
        assert!(page.contains("接下來 60 分鐘內的所有操作"), "{page}");

        run += 1;
        f.say("me", "again").await;
        let page = f.wait_for(&format!("run?id={run}"), "again (ran)").await;
        assert!(page.contains("自動允許（1 小時內都允許）"));
        assert!(page.contains("echo PRIVATE-command"));

        f.act(action, form).await;
        assert!(!f.page("status").await.contains("ask-again"), "{action}");
    }
    let page = f.act_in("ask-again", &[]).await;
    assert!(page.contains("目前沒有自動允許的操作。"));
    let log = String::from_utf8(LOG.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("allowed without asking") && !log.contains("PRIVATE"));
}

#[tokio::test]
async fn the_yolo_mode_is_off_until_it_is_checked() {
    let tunnel = FakeTunnel {
        public_url: "https://fake.example".into(),
    };
    let agent = Arc::new(AskingAgent::default());
    let f = Fixture::with(agent, keychain(), Arc::new(tunnel)).await;
    let checked = |page: &str| {
        let field = page.split_once("name=\"yolo\"").unwrap().1;
        field.split_once('>').unwrap().0.contains(" checked")
    };
    f.set_up().await;
    const FIRST: &str = "agent?agent=1";
    assert!(!checked(&f.page(FIRST).await));

    f.say("me", "please").await;
    f.wait_for("status", "允許這一次").await;
    let page = f.act("yolo", &[("agent", "1"), ("yolo", "on")]).await;
    assert!(checked(&page) && page.contains("已開啟 yolo 模式"));
    let page = f.wait_for("run?id=1", "please (ran)").await;
    assert!(page.contains("自動允許（yolo 模式）"));
    assert!(f.page("status").await.contains("yolo 模式開啟中"));
    assert!(f.page("settings").await.contains("yolo 模式開啟中"));
    f.say("me", "again").await;
    f.wait_for("run?id=2", "again (ran)").await;

    // It comes with the agent, which is said where one is chosen.
    let page = f.page("add-account").await;
    assert!(page.contains("yolo 模式開啟中，執行操作前不會詢問。"));
    f.link_second("1").await;
    let page = f.page("status").await;
    assert_eq!(page.matches("ask-again").count(), 1);
    f.act_for(&f.second, "ask-again", &[]).await;
    assert!(f.page("status").await.contains("yolo 模式開啟中"));

    let page = f.act("ask-again", &[("agent", "1")]).await;
    assert!(page.contains("已恢復詢問") && !page.contains("yolo 模式開啟中"));
    assert!(!checked(&f.page(FIRST).await));
    let on = f.act("yolo", &[("agent", "1"), ("yolo", "on")]).await;
    assert!(checked(&on));
    let off = f.act("yolo", &[("agent", "1")]).await;
    assert!(!checked(&off) && off.contains("已關閉 yolo 模式"));
    let page = f.act("yolo", &[("agent", "99"), ("yolo", "on")]).await;
    assert!(page.contains("這個 agent 已經不存在。"));
    f.say("me", "more").await;
    f.wait_for("status", "允許這一次").await;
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
async fn unpairing_ends_the_access_and_new_credentials_do_not() {
    let f = Fixture::ready(None).await;
    let page = f.act_in("unpair", &[]).await;
    assert!(page.contains("請先勾選確認"));
    f.act_in("unpair", &[("confirmed", "yes")]).await;
    f.wait_for("setup", "配對你的 LINE 帳號").await;
    f.pair("me").await;
    f.wait_for("setup", "設定完成").await;

    // New credentials keep the pairing.
    let line = [("channel_secret", SECRET), ("access_token", TOKEN)];
    let page = f.act_in("line", &line).await;
    assert!(page.contains("已更新憑證"));
    // Those of another account change nothing.
    let page = f.act_in("line", &second_line("")).await;
    assert!(page.contains("另一個官方帳號「&#60;i&#62;Crow") && page.contains("沒有儲存"));
    let mine = page.split_once("這裡連結的是「").unwrap().1;
    assert!(!mine.starts_with("&#60;i&#62;Crow"), "{page}");
    assert_eq!(f.say("me", "still here").await, 200);
    f.reply_with("still here").await;
    let o = f.engine.overview().await.unwrap();
    assert!(o.accounts.len() == 1 && o.accounts[0].paired);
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
    let page = f
        .act("sign-in", &[("kind", "codex"), ("action", "start")])
        .await;
    assert!(page.contains("請先選擇或加入"));
    assert_eq!(*agent.probes.lock().unwrap(), 0);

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

    let page = f
        .act("sign-in", &[("kind", "claude"), ("action", "start")])
        .await;
    assert!(page.contains("請在瀏覽器完成登入") && page.contains("value=\"cancel\""));
    // A second click does not start a second one.
    f.act("sign-in", &[("kind", "claude"), ("action", "start")])
        .await;
    let page = f
        .act("sign-in", &[("kind", "claude"), ("action", "cancel")])
        .await;
    assert!(!page.contains("登入沒有完成"));
    f.wait_for("setup", "value=\"start\"").await;

    f.act("sign-in", &[("kind", "claude"), ("action", "start")])
        .await;
    agent.sign_in.send_replace(Some(false));
    f.wait_for("setup", "登入沒有完成").await;
    f.act("sign-in", &[("kind", "claude"), ("action", "start")])
        .await;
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
    // Only Linux may have no keychain at all, and then the owner has a choice.
    let no_keychain = cfg!(target_os = "linux");
    assert_eq!(page.contains("可以先略過。填寫 LINE 憑證時"), no_keychain);
    assert_eq!(page.contains("請選擇允許"), !no_keychain);
    // It is still there.
    f.act("environment", &[("action", "check")]).await;
    f.wait_for("setup", "value=\"skip\"").await;
    let page = f.finish_check().await;
    assert!(page.contains("已略過：") && page.contains("連線到 LINE"));
}

#[tokio::test]
async fn the_programs_are_set_up_without_disturbing_each_other() {
    let claude = Growing::new(AgentError::NotFound);
    claude.now(Ok(()));
    let codex = Growing::new(AgentError::NotSignedIn);
    let agents: [Arc<dyn Agent>; 2] = [claude.clone(), codex.clone()];
    let tunnel = FakeTunnel {
        public_url: "https://fake.example".into(),
    };
    let f = Fixture::with_agents(agents, keychain(), Arc::new(tunnel)).await;
    f.set_up().await;
    let page = f.page("settings").await;
    assert!(page.contains("加入 Codex") && page.contains("未使用"));
    assert_eq!(*codex.probes.lock().unwrap(), 0);

    f.act("platform", &[("kind", "codex")]).await;
    let page = f.wait_for("settings", "登入 Codex</button>").await;
    assert!(page.contains("9.9.9") && !page.contains("登入 Claude Code</button>"));
    // It is not the one that answers, so nothing is missing.
    f.wait_for("setup", "設定完成").await;

    // One signs in again while the other one is taken back.
    claude.now(Err(AgentError::NotSignedIn));
    f.act("platform", &[("kind", "claude")]).await;
    f.wait_for("settings", "登入 Claude Code</button>").await;
    let sign_in = |kind, action| [("kind", kind), ("action", action)];
    f.act("sign-in", &sign_in("claude", "start")).await;
    let page = f.act("sign-in", &sign_in("codex", "start")).await;
    assert_eq!(page.matches("請在瀏覽器完成登入").count(), 2);
    let page = f.act("sign-in", &sign_in("codex", "cancel")).await;
    assert_eq!(page.matches("請在瀏覽器完成登入").count(), 1);
    assert!(page.contains("已啟動 Claude Code 的登入流程"));
    f.act("sign-in", &sign_in("codex", "start")).await;
    codex.sign_in.send_replace(Some(true));
    let page = f.wait_for("settings", "9.9.9").await;
    assert!(page.contains("已啟動 Claude Code 的登入流程"));

    // A wrong path is explained where it was typed.
    let page = f
        .act("platform", &[("kind", "codex"), ("program", "relative")])
        .await;
    assert!(page.contains("絕對路徑。"));
    assert_eq!(page.matches("value=\"relative\"").count(), 1);
    assert_eq!(page.matches("<details open>").count(), 2);
}

#[tokio::test]
async fn agents_are_added_changed_and_removed() {
    let f = Fixture::ready(None).await;
    let page = f.page("agent").await;
    assert!(page.contains("沒有隔離") && page.contains("value=\"claude\" checked"));

    // What was typed survives the way through the folders.
    let work = f.dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let work = work.to_str().unwrap();
    let encoded: String = work.bytes().map(|b| format!("%{b:02x}")).collect();
    let page = f
        .page(&format!(
            "folders?name=%3Cb%3E+%26&kind=codex&path={encoded}"
        ))
        .await;
    assert!(page.contains("name=\"name\" value=\"&#60;b&#62; &#38;\""));
    assert!(page.contains("name=\"kind\" value=\"codex\""));
    assert!(page.contains("name=%3Cb%3E%20%26&#38;kind=codex"));
    let name = "<b> &";
    let new = [("name", name), ("kind", "codex"), ("path", work)];
    let page = f.act("working-dir", &new).await;
    assert!(page.contains("讀取檔案不會詢問") && page.contains("&#60;b&#62; &#38;"));
    // Seeing the risk is not agreeing to it.
    assert_eq!(f.engine.overview().await.unwrap().agents.len(), 1);
    let mut agreed = new.to_vec();
    agreed.push(("confirmed", "yes"));
    let page = f.act("working-dir", &agreed).await;
    assert!(page.contains("<strong>&#60;b&#62; &#38;</strong>") && !page.contains("<b> &"));
    let o = f.engine.overview().await.unwrap();
    assert_eq!(o.agents.len(), 2);
    assert_eq!(o.accounts[0].agent.as_ref().unwrap().id, 1);

    for (name, problem) in [
        ("claude CODE", "已經有同名的"),
        ("  ", "請填入 agent 的名稱"),
        ("a\u{202e}b", "無法使用的字元"),
    ] {
        let page = f.add(name, "codex").await;
        assert!(page.contains(problem) && page.contains("value=\"codex\" checked"));
    }
    assert!(f.add("x", "other").await.contains("請選擇平台"));

    // The same directory needs no second consent, and the kind stays.
    let change = [("agent", "2"), ("name", "工作"), ("path", work)];
    let page = f.act("working-dir", &change).await;
    assert!(page.contains("已儲存 agent") && page.contains("<strong>工作</strong>"));
    let page = f.page("agent?agent=2").await;
    assert!(page.contains("平台：Codex") && !page.contains("type=\"radio\""));
    let root = f.dir.path().to_str().unwrap();
    let elsewhere = [("agent", "2"), ("name", "工作"), ("path", root)];
    let page = f.act("working-dir", &elsewhere).await;
    assert!(page.contains("確認工作目錄"));

    let page = f.act("remove-agent", &[("agent", "2")]).await;
    assert!(page.contains("請先勾選確認"));
    let remove = |id| [("agent", id), ("confirmed", "yes")];
    assert!(
        f.act("remove-agent", &remove("1"))
            .await
            .contains("正在回覆")
    );
    let page = f.act("remove-agent", &remove("2")).await;
    assert!(page.contains("已移除 agent") && !page.contains("<strong>工作</strong>"));
    assert!(std::path::Path::new(work).is_dir());
    let gone = f.get("agent?agent=2").header("cookie", &f.cookie);
    assert_eq!(gone.send().await.unwrap().status(), 404);
}

#[tokio::test]
async fn another_agent_answers_after_the_owner_agreed_to_stop_the_work() {
    let f = Fixture::ready(Some(request("request-1"))).await;
    // There is nothing to choose from yet.
    assert!(!f.page("settings").await.contains("更換 agent</button>"));
    let page = f.add("<i>工作", "codex").await;
    assert!(page.contains("更換 agent</button>"), "{page}");
    f.say("me", "one").await;
    let page = f.wait_for("status", "允許這一次").await;
    assert!(page.contains("「Claude Code」想"));
    f.say("me", "two").await;
    f.wait_for("status", "排隊中：1 則").await;

    let page = f.act_in("answer", &[("agent", "2")]).await;
    assert!(page.contains("還有 2 個工作沒有完成") && page.contains("&#60;i&#62;工作"));
    // Asking changed nothing.
    assert!(f.page("status").await.contains("允許這一次"));
    let page = f
        .act_in("answer", &[("agent", "2"), ("confirmed", "yes")])
        .await;
    assert!(page.contains("停止 2 個工作"));
    assert!(!page.contains("配對你的 LINE 帳號"));
    let page = f.page("run?id=1").await;
    assert!(page.contains("已停止") && page.contains("由 Claude Code 執行"));
    let decide = [("id", "request-1"), ("decision", "allow")];
    assert!(f.act("decide", &decide).await.contains("已經決定或失效"));

    f.say("me", "/status").await;
    f.reply_with("Agent：<i>工作").await;
    let page = f.act_in("answer", &[("agent", "2")]).await;
    assert!(page.contains("沒有變更"));
    // What an agent did stays when it is removed.
    f.act("remove-agent", &[("agent", "1"), ("confirmed", "yes")])
        .await;
    assert!(f.page("history").await.contains("Claude Code（已移除）"));
    assert!(f.page("run?id=2").await.contains("Claude Code（已移除）"));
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
    let menu = format!("rich-menu?id={}", f.id(&f.line).await);
    // Nothing happens at LINE before the owner asks for it.
    let page = f.page(&menu).await;
    assert!(page.contains("查不到使用中的圖文選單") && page.contains("Official Account Manager"));
    // The script would load it, and so ask LINE, again and again.
    assert!(!page.contains("data-live") && !page.contains("value=\"remove\""));
    assert!(menus.lock().changes.is_empty());

    let page = f.act_in("rich-menu", &[("action", "install")]).await;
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

    let page = f.act_in("rich-menu", &[("action", "remove")]).await;
    assert!(page.contains("已關閉圖文選單") && page.contains("查不到使用中的圖文選單"));
    assert!(menus.ids().is_empty());
}

#[tokio::test]
async fn trouble_with_the_menu_does_not_stop_the_messages() {
    let f = Fixture::ready(None).await;
    let menus = f.line.lock().unwrap().menus.clone();
    let menu = format!("rich-menu?id={}", f.id(&f.line).await);

    menus.lock().refuse = Some(("POST /v2/bot/richmenu", 429));
    let page = f.act_in("rich-menu", &[("action", "install")]).await;
    assert!(page.contains("每小時") && page.contains("啟用圖文選單"));
    menus.lock().refuse = Some(("GET", 500));
    let page = f.page(&menu).await;
    assert!(page.contains("LINE 回報錯誤") && page.contains("不影響收發訊息"));
    assert_eq!(f.say("me", "still there?").await, 200);
    f.reply_with("still there?").await;
    menus.lock().refuse = None;

    // Someone else's menu stays until the owner agrees.
    menus.add_foreign("shop", "<i>Shop</i>");
    let page = f.page(&menu).await;
    assert!(page.contains("&#60;i&#62;Shop") && page.contains("name=\"replace\" value=\"shop\""));
    let install = [("action", "install"), ("replace", "shop")];
    let page = f.act_in("rich-menu", &install).await;
    assert!(page.contains("再確認一次"));
    assert_eq!(menus.lock().default.as_deref(), Some("shop"));
    let agreed = [install[0], install[1], ("confirmed", "yes")];
    let page = f.act_in("rich-menu", &agreed).await;
    assert!(page.contains("正在使用 homepigeon 的圖文選單。"));
    assert!(menus.ids().contains(&"shop".to_string()));
}

/// Asks about every message that starts with `ask`, and works on `slow` until
/// it is stopped.
struct Busy;

#[async_trait]
impl Agent for Busy {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        FakeAgent::default().probe().await
    }

    async fn run(
        &self,
        run: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        let prompt = run.prompt.expose().clone();
        if prompt.starts_with("slow") {
            cancel.cancelled().await;
            return Err(AgentError::Cancelled);
        }
        let approval = prompt.starts_with("ask").then(|| request(&prompt));
        FakeAgent { approval }.run(run, host, cancel).await
    }
}

/// Two accounts that are ready, with the same agent.
async fn two_accounts(secrets: Arc<Memory>) -> Fixture {
    let tunnel = FakeTunnel {
        public_url: "https://fake.example".into(),
    };
    let f = Fixture::with(Arc::new(Busy), Ok(secrets), Arc::new(tunnel)).await;
    f.set_up().await;
    f.wait_for("setup", "設定完成").await;
    f.link_second("").await;
    f
}

#[tokio::test]
async fn two_accounts_work_at_the_same_time() {
    let f = two_accounts(Arc::default()).await;
    // The first one works while the second one is asked and answers.
    f.say("me", "slow PRIVATE-1").await;
    f.wait_for("status", "slow PRIVATE-1").await;
    f.say_to(&f.second, "me", "ask-2").await;
    let page = f.wait_for("status", "允許這一次").await;
    assert_eq!(page.matches("停止這個工作").count(), 2);
    assert!(page.contains("官方帳號：&#60;i&#62;Crow") && !page.contains("<i>Crow"));
    assert!(page.contains("來自「&#60;b&#62;Pigeon&#60;/b&#62;」"));
    assert!(!page.contains("排隊中："));
    let state = f.state().await;
    assert_eq!(state["text"], "有操作等待你決定");
    f.act("decide", &[("id", "ask-2"), ("decision", "allow")])
        .await;
    f.wait_for("run?id=2", "ask-2 (ran)").await;
    f.say_to(&f.second, "me", "again").await;
    // Its free reply brings what is waiting there, and nothing of the other.
    f.replied(&f.second, "ask-2 (ran)").await;
    f.wait_for("run?id=3", "<p>完成").await;
    assert!(f.page("run?id=1").await.contains("執行中"));

    // Only the chosen one is stopped.
    f.say_to(&f.second, "me", "slow PRIVATE-2").await;
    f.wait_for("status", "slow PRIVATE-2").await;
    f.act("stop", &[("run", "1")]).await;
    f.wait_for("run?id=1", "已停止").await;
    let page = f.page("status").await;
    assert_eq!(page.matches("停止這個工作").count(), 1);
    let running = f.engine.overview().await.unwrap().running;
    assert_eq!(running[0].channel.as_str(), f.id(&f.second).await);
}

#[tokio::test]
async fn an_account_is_added_while_another_one_works() {
    let f = Fixture::with(
        Arc::new(Busy),
        keychain(),
        Arc::new(FakeTunnel {
            public_url: "https://fake.example".into(),
        }),
    )
    .await;
    f.set_up().await;
    f.wait_for("setup", "設定完成").await;
    f.say("me", "ask-1").await;
    f.wait_for("status", "允許這一次").await;

    // With several agents, one has to be chosen.
    f.add("工作", "codex").await;
    let page = f.page("add-account").await;
    assert_eq!(page.matches("name=\"agent\"").count(), 2);
    assert!(!page.contains(" checked") && page.contains("同一個平台帳號的用量額度"));
    // Both agents work where the first account works.
    assert_eq!(page.matches("可能修改到相同的檔案").count(), 2);
    let page = f.act("line", &second_line("")).await;
    assert!(page.contains("請選擇由哪個 agent 回覆"));
    // A mistake keeps the choice, but not the secrets.
    let mut wrong = second_line("2");
    wrong[2].1 = "PRIVATE-wrong";
    let page = f.act("line", &wrong).await;
    assert!(page.contains("不接受") && page.contains("value=\"2\" required checked"));
    assert!(!page.contains("PRIVATE") && !page.contains(SECOND_SECRET));
    // One that is linked already is not linked twice.
    let again = [
        ("agent", "2"),
        ("channel_secret", SECRET),
        ("access_token", TOKEN),
    ];
    let page = f.act("line", &again).await;
    assert!(page.contains("已經連結") && page.contains("新增官方帳號"));

    let page = f.act("line", &second_line("2")).await;
    assert!(page.contains("&#60;i&#62;Crow") && page.contains("「工作」，在"));
    assert!(page.contains("只能配對你自己的 LINE 帳號") && page.contains("可能修改到相同的檔案"));
    // It does not start the setup again, but it is not forgotten.
    let home = f.get("").header("cookie", &f.cookie).send().await.unwrap();
    assert_eq!(home.headers()["location"], "status");
    let page = f.page("settings").await;
    assert!(page.contains("尚未配對") && page.contains("正在回覆「&#60;i&#62;Crow"));

    // The code of one is worth nothing in the other.
    let code = f.code(&f.second).await;
    f.say("me", &code).await;
    assert_eq!(f.say_to(&f.second, "me", "PRIVATE-early").await, 200);
    let o = f.engine.overview().await.unwrap();
    assert!(o.accounts[0].paired && !o.accounts[1].paired);
    f.say_to(&f.second, "me", &code).await;
    f.replied(&f.second, "配對完成").await;
    assert!(!f.page("history").await.contains("PRIVATE-early"));

    let page = f.act_for(&f.second, "line", &second_line("")).await;
    assert!(page.contains("已更新憑證"));
    let before = f.webhook().await;
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port().to_string();
    drop(free);
    f.act("public", &[("kind", "quick"), ("port", &port)]).await;
    let since = Instant::now();
    while !f.webhook().await.ends_with(&port) {
        assert!(since.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!before.ends_with(&port));

    // The first one was never interrupted.
    f.act("decide", &[("id", "ask-1"), ("decision", "allow")])
        .await;
    f.wait_for("run?id=1", "ask-1 (ran)").await;
}

#[tokio::test]
async fn trouble_with_one_account_leaves_the_other_alone() {
    let f = two_accounts(Arc::default()).await;
    for _ in 0..200 {
        if f.state().await["level"] == "ok" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(f.state().await["level"], "ok");
    let id = f.id(&f.second).await;
    f.second.lock().unwrap().refused = true;
    // The address changes, so every account has to tell LINE.
    f.act("public", &[("kind", "quick"), ("port", "0")]).await;
    let since = Instant::now();
    loop {
        let state = f.state().await;
        if state["text"] == "「<i>Crow</i>」的LINE webhook需要處理" {
            break;
        }
        assert!(since.elapsed() < Duration::from_secs(20), "{state}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f.wait_for(&format!("account?id={id}"), "異常").await;
    f.say("me", "still fine").await;
    f.reply_with("still fine").await;

    // The settings of one are not those of the other.
    let page = f.act_in("push", &[("push", "approvals")]).await;
    assert!(page.contains("value=\"approvals\" selected"));
    let page = f.page(&format!("account?id={id}")).await;
    assert!(page.contains("value=\"off\" selected"));
}

#[tokio::test]
async fn missing_credentials_are_asked_for_by_name() {
    let secrets = Arc::new(Memory::default());
    let f = two_accounts(secrets.clone()).await;
    let page = format!("account?id={}", f.id(&f.second).await);
    assert!(f.page(&page).await.contains("（已儲存）"));

    let stored = secrets.secrets.lock().unwrap().len();
    *secrets.lossy.lock().unwrap() = true;
    f.act_for(&f.second, "line", &second_line("")[1..]).await;
    *secrets.lossy.lock().unwrap() = false;
    let shown = f.wait_for(&page, "的憑證，請重新輸入").await;
    assert!(shown.contains("找不到「&#60;i&#62;Crow") && !shown.contains("（已儲存）"));

    // Those of the other account are not taken.
    let other = [("channel_secret", SECRET), ("access_token", TOKEN)];
    let shown = f.act_for(&f.second, "line", &other).await;
    assert!(shown.contains("這裡連結的是「&#60;i&#62;Crow") && shown.contains("沒有儲存"));
    assert!(shown.contains("的憑證，請重新輸入"));

    // The right ones work at once, and the pairing is still there.
    let shown = f.act_for(&f.second, "line", &second_line("")[1..]).await;
    assert!(shown.contains("已更新憑證") && !shown.contains("請重新輸入"));
    assert_eq!(secrets.secrets.lock().unwrap().len(), stored);
    f.wait_for(&page, "已連結「&#60;i&#62;Crow").await;
    f.say_to(&f.second, "me", "back again").await;
    f.replied(&f.second, "back again").await;
}

#[tokio::test]
async fn removing_an_account_ends_only_its_work() {
    let secrets = Arc::new(Memory::default());
    let f = two_accounts(secrets.clone()).await;
    let id = f.id(&f.second).await;
    f.say("me", "ask-1").await;
    f.say_to(&f.second, "me", "slow PRIVATE-2").await;
    f.say_to(&f.second, "me", "PRIVATE-3").await;
    f.wait_for("status", "排隊中：1 則").await;

    // Asking changes nothing.
    let page = f.act_for(&f.second, "remove-account", &[]).await;
    assert!(page.contains("還有 2 個工作沒有完成") && page.contains("&#60;i&#62;Crow"));
    assert!(page.contains("Use webhook") && page.contains(&format!("rich-menu?id={id}")));
    assert!(f.page("status").await.contains("slow PRIVATE-2"));

    // The keychain fails, but the account is gone all the same.
    *secrets.stuck.lock().unwrap() = true;
    let webhook = format!("{}/line/{id}/webhook", f.webhook().await);
    let page = f
        .act_for(&f.second, "remove-account", &[("confirmed", "yes")])
        .await;
    assert!(page.contains("已移除官方帳號") && !page.contains("Crow"));
    let running = f.engine.overview().await.unwrap().running;
    assert_eq!(running.len(), 1);
    let since = Instant::now();
    while f.http.post(&webhook).send().await.unwrap().status() != 404 {
        assert!(since.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let page = f.page("history").await;
    assert!(page.contains("來自「&#60;i&#62;Crow&#60;/i&#62;」（已移除）"));
    let gone = f.get(&format!("account?id={id}"));
    let gone = gone.header("cookie", &f.cookie).send().await.unwrap();
    assert_eq!(gone.status(), 404);
    // Its forms may still be open somewhere.
    let stale = [("account", id.as_str()), ("confirmed", "yes")];
    assert!(f.act("unpair", &stale).await.contains("已經不存在"));

    f.act("decide", &[("id", "ask-1"), ("decision", "allow")])
        .await;
    f.wait_for("run?id=1", "ask-1 (ran)").await;

    // Without the last one, only this step of the setup is left.
    f.act_in("remove-account", &[("confirmed", "yes")]).await;
    let page = f.page("setup").await;
    assert!(page.contains("連結 LINE 官方帳號"));
    let o = f.engine.overview().await.unwrap();
    assert!(o.accounts.is_empty() && o.public.kind.is_some() && !o.agents.is_empty());

    // The next start deletes what was left in the keychain.
    assert_eq!(secrets.secrets.lock().unwrap().len(), 4);
    *secrets.stuck.lock().unwrap() = false;
    f.shutdown.cancel();
    let fakes = Fakes {
        line_api: "http://127.0.0.1:1".into(),
        secrets: Ok(secrets.clone()),
        agents: [Arc::new(Busy), Arc::new(Busy)],
        tunnel: Arc::new(DeadTunnel),
    };
    let store = Arc::new(Store::open(f.dir.path()).unwrap());
    let engine = Engine::for_test(store, f.dir.path().into(), fakes).unwrap();
    let (engine, shutdown) = (Arc::new(engine), CancellationToken::new());
    let running = tokio::spawn({
        let shutdown = shutdown.clone();
        async move { engine.run(shutdown).await }
    });
    let since = Instant::now();
    while !secrets.secrets.lock().unwrap().is_empty() {
        assert!(since.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    shutdown.cancel();
    running.await.unwrap();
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

const FOLDED: [&str; 7] = [
    "public", "claude", "codex", "answer", "line", "webhook", "pairing",
];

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
        "公開網址</strong>",
        "自動啟動</strong>",
        "<h2>Agents</h2>",
        "正在回覆「&#60;b&#62;Pigeon",
        f.dir.path().to_str().unwrap(),
        "<h2>平台</h2>",
        "Claude Code</strong>",
        "已登入",
        "Codex</strong>",
        "未使用",
        "<h2>LINE</h2>",
        "回覆的 agent</strong>",
        "憑證</strong>",
        "@pigeon",
        "Webhook</strong>",
        "配對</strong>",
        "已配對一個 LINE 帳號",
        "圖文選單</strong>",
        "主動通知</strong>",
        "移除官方帳號</strong>",
        "新增官方帳號</a>",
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
    let page = f.act_in("line", &line("PRIVATE-s", TOKEN)).await;
    assert!(is_open(&page, "line") && wrong(&page, "channel_secret"));
    assert!(!page.contains("PRIVATE-s") && !page.contains(TOKEN));
    let page = f.act_in("line", &line(SECRET, "PRIVATE-wrong")).await;
    assert!(wrong(&page, "access_token") && !page.contains("PRIVATE-wrong"));
    let relative = [("kind", "claude"), ("program", "relative")];
    let page = f.act("platform", &relative).await;
    assert!(is_open(&page, "claude") && wrong(&page, "program"));
    assert!(page.contains("value=\"relative\""));

    // What worked is confirmed there, and needs no form any more.
    let page = f.act_in("line", &line(SECRET, TOKEN)).await;
    assert!(!is_open(&page, "line"));
    let own = page.split_once("id=\"line\"").unwrap().1;
    let own = own.split_once("id=\"webhook\"").unwrap().0;
    assert!(own.contains("已更新憑證。"));
    let page = f.act_in("push", &[("push", "approvals")]).await;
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
    let menu = format!("rich-menu-row?id={}", f.id(&f.line).await);
    // Not with the page, which works without LINE and without the script.
    menus.lock().refuse = Some(("GET", 500));
    for _ in 0..3 {
        let page = f.page("settings").await;
        assert!(
            page.contains(&format!("data-load=\"{menu}\""))
                && page.contains("href=\"rich-menu?id=")
        );
        assert!(!page.contains("LINE 回報錯誤"));
    }
    let row = f.page(&menu).await;
    assert!(row.contains("無法取得狀態：LINE 回報錯誤") && !row.contains("role=\"switch\""));
    menus.lock().refuse = None;

    let row = f.page(&menu).await;
    assert!(row.contains("aria-checked=\"false\"") && row.contains("Official Account Manager"));
    assert!(!row.contains("data-live") && !row.contains("<html"));
    let from = ("from", "settings");
    let page = f.act_in("rich-menu", &[("action", "install"), from]).await;
    assert!(page.contains("<h1>設定</h1>") && page.contains("圖文選單已啟用"));
    let row = f.page(&menu).await;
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
    let row = f.page(&menu).await;
    assert!(row.contains("aria-checked=\"true\"") && row.contains("舊版"));
    menus.lock().menus[0].definition["name"] = json!(name);

    // Another service took over, and ours is left.
    menus.add_foreign("shop", "<i>Shop</i>");
    let row = f.page(&menu).await;
    assert!(row.contains("aria-checked=\"false\"") && row.contains("&#60;i&#62;Shop"));
    assert!(row.contains("還留著") && row.contains("value=\"shop\""));
    menus.lock().other_tool = true;
    menus.lock().default = None;
    let row = f.page(&menu).await;
    assert!(row.contains("其他工具") && row.contains("aria-checked=\"false\""));
}

#[tokio::test]
async fn each_account_has_its_own_way_and_page() {
    let f = two_accounts(Arc::default()).await;
    let page = f.wait_for("status", "2 個官方帳號都可以使用").await;
    let now = part(&page, "ways-live");
    assert_eq!(now.matches("<ol class=\"route\"").count(), 2);
    let id = f.id(&f.second).await;

    // What is wrong with one is marked in its way, and leads to its setting.
    f.second.lock().unwrap().webhook = OTHER_WEBHOOK.into();
    f.act("public", &[("kind", "quick"), ("port", "0")]).await;
    let page = f.wait_for("status", "使用其他服務的 webhook").await;
    let now = part(&page, "ways-live");
    assert_eq!(now.matches("<li class=\"bad\">").count(), 1, "{now}");
    let (_, second) = now.split_once("&#60;i&#62;Crow").unwrap();
    assert!(second.contains("<li class=\"bad\">"));
    assert!(page.contains("「&#60;i&#62;Crow&#60;/i&#62;」的LINE webhook"));
    let link = format!("account?id={id}&#38;open=webhook#webhook");
    assert!(page.contains(&link), "{page}");
    let page = f.page(&format!("account?id={id}&open=webhook")).await;
    assert!(is_open(&page, "webhook") && page.contains("改用這台電腦"));

    // The settings lead to both, and show the forms of none.
    let page = f.page("settings").await;
    assert_eq!(page.matches("href=\"account?id=").count(), 2);
    assert!(!page.contains("主動通知") && !page.contains("rich-menu"));
    let page = f.act_for(&f.second, "push", &[("push", "approvals")]).await;
    assert!(page.contains("<h1>&#60;i&#62;Crow") && page.contains("已儲存通知設定"));
    let install = [("action", "install"), ("from", "settings")];
    let page = f.act_for(&f.second, "rich-menu", &install).await;
    assert!(page.contains("<h1>&#60;i&#62;Crow") && page.contains("圖文選單已啟用"));
}

/// Has a sandbox, as long as this is `Ok`, and notes how it was run.
struct Boxed {
    sandbox: Mutex<Result<(), AgentError>>,
    /// The prompt, whether it continued a conversation, and what it saw.
    runs: Mutex<Vec<(String, bool, Option<Confinement>)>>,
}

impl Boxed {
    fn new(sandbox: Result<(), NoSandbox>) -> Arc<Self> {
        Arc::new(Self {
            sandbox: Mutex::new(sandbox.map_err(AgentError::NoSandbox)),
            runs: Mutex::default(),
        })
    }

    fn now(&self, sandbox: Result<(), NoSandbox>) {
        *self.sandbox.lock().unwrap() = sandbox.map_err(AgentError::NoSandbox);
    }

    /// The last run: whether it continued, and the folders and their access.
    /// `None` if it had no sandbox.
    fn last(&self) -> (bool, Option<Vec<(PathBuf, bool)>>) {
        let runs = self.runs.lock().unwrap();
        let (_, resumed, sandbox) = runs.last().expect("something ran");
        let folders = |sandbox: &Confinement| {
            let folders = sandbox.folders.iter();
            folders.map(|f| (f.path.clone(), f.writable)).collect()
        };
        (*resumed, sandbox.as_ref().map(folders))
    }
}

#[async_trait]
impl Agent for Boxed {
    async fn probe(&self) -> Result<AgentInfo, AgentError> {
        FakeAgent::default().probe().await
    }

    async fn check_sandbox(&self) -> Result<(), AgentError> {
        self.sandbox.lock().unwrap().clone()
    }

    async fn run(
        &self,
        run: RunRequest,
        host: Arc<dyn RunHost>,
        cancel: CancellationToken,
    ) -> Result<RunOutcome, AgentError> {
        if run.sandbox.is_some() {
            self.check_sandbox().await?;
        }
        self.runs.lock().unwrap().push((
            run.prompt.expose().clone(),
            run.resume.is_some(),
            run.sandbox.clone(),
        ));
        Busy.run(run, host, cancel).await
    }
}

/// An owner whose first agent works in a directory of its own, with the way
/// that the setup offers, and the directories `work`, `docs` and `docs/deep`.
async fn boxed(agent: Arc<Boxed>) -> (Fixture, tempfile::TempDir, PathBuf) {
    let tunnel = FakeTunnel {
        public_url: "https://fake.example".into(),
    };
    let f = Fixture::with(agent, keychain(), Arc::new(tunnel)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("work")).unwrap();
    std::fs::create_dir_all(dir.path().join("docs/deep")).unwrap();
    let root = real(dir.path());
    f.begin().await;
    let work = root.join("work");
    let work = work.to_str().unwrap();
    let page = f.act("working-dir", &[("path", work)]).await;
    assert!(page.contains("確認工作目錄"), "{page}");
    // Whatever the page offers, nothing is chosen here.
    f.act("working-dir", &[("path", work), ("confirmed", "yes")])
        .await;
    let line = [("channel_secret", SECRET), ("access_token", TOKEN)];
    f.act("line", &line).await;
    f.act("public", &[("kind", "quick"), ("port", "0")]).await;
    f.wait_for("setup", "配對你的 LINE 帳號").await;
    f.pair("me").await;
    f.wait_for("setup", "設定完成").await;
    (f, dir, root)
}

/// As the engine saves it.
fn real(path: &Path) -> PathBuf {
    let real = path.canonicalize().unwrap();
    let text = real.to_str().unwrap();
    text.strip_prefix(r"\\?\").unwrap_or(text).into()
}

fn is_on(page: &str) -> bool {
    let (_, section) = page.split_once("<section id=\"sandbox\">").unwrap();
    let (_, switch) = section.split_once("aria-checked=\"").unwrap();
    switch.starts_with("true")
}

const PAGE: &str = "agent?agent=1";

impl Fixture {
    async fn scope(&self) -> Scope {
        let o = self.engine.overview().await.unwrap();
        o.agents[0].scope.clone()
    }

    async fn folder(&self, action: &str, path: &Path) -> String {
        let path = path.to_str().unwrap();
        let form = [("agent", "1"), ("path", path), ("action", action)];
        self.act("folder", &form).await
    }

    /// Sends a message, and waits until it was answered.
    async fn ask(&self, run: u32, text: &str) {
        self.say("me", text).await;
        self.wait_for(&format!("run?id={run}"), "<p>完成").await;
    }
}

#[tokio::test]
async fn a_new_agent_sees_only_its_directory_and_what_is_shared() {
    let agent = Boxed::new(Ok(()));
    let (f, _dir, root) = boxed(agent.clone()).await;
    assert!(f.scope().await.sandbox);
    let page = f.page(PAGE).await;
    assert!(is_on(&page) && page.contains("還沒有共享資料夾"));
    assert!(page.contains("不會防止 agent 把看得到的內容傳到網路"));
    assert!(!page.contains("這個 agent 沒有沙箱"));
    let settings = f.page("settings").await;
    assert!(settings.contains("<span class=\"ok\">使用沙箱</span>"));
    assert!(!settings.contains("沒有沙箱"));
    f.ask(1, "one").await;
    assert_eq!(agent.last(), (false, Some(vec![])));

    // Mistakes are shown at the field, with what was typed.
    let docs = root.join("docs");
    for (path, problem) in [
        (root.join("gone"), "找不到這個資料夾"),
        (root.join("work"), "在工作目錄裡面"),
        (f.dir.path().into(), "homepigeon 的資料"),
        ("relative".into(), "絕對路徑"),
    ] {
        let page = f.folder("add", &path).await;
        let wrong = page
            .split_once("id=\"wrong-folder-path\"")
            .expect(problem)
            .1;
        assert!(wrong.split_once("</span>").unwrap().0.contains(problem));
        assert!(page.contains("aria-describedby=\"wrong-folder-path\""));
    }
    assert!(f.scope().await.folders.is_empty());

    // Seeing more does not interrupt the conversation, and is read-only.
    let page = f.folder("add", &docs).await;
    assert!(page.contains("已新增共享資料夾") && page.contains("唯讀</small>"));
    f.ask(2, "two").await;
    assert_eq!(agent.last(), (true, Some(vec![(docs.clone(), false)])));
    assert!(f.folder("add", &docs).await.contains("已經在清單裡"));
    let page = f.folder("open", &docs).await;
    assert!(page.contains("可以寫入</strong>"));
    f.ask(3, "three").await;
    assert_eq!(agent.last(), (true, Some(vec![(docs.clone(), true)])));
    // It could be changed through the other one.
    let page = f.folder("add", &docs.join("deep")).await;
    assert!(page.contains("無法維持唯讀"));

    // Less means another conversation.
    let page = f.folder("close", &docs).await;
    assert!(page.contains("下一則訊息會開始新的對話"));
    f.ask(4, "four").await;
    assert_eq!(agent.last(), (false, Some(vec![(docs.clone(), false)])));
    f.ask(5, "five").await;
    assert!(agent.last().0);
    f.folder("remove", &docs).await;
    f.ask(6, "six").await;
    assert_eq!(agent.last(), (false, Some(vec![])));
    assert!(docs.is_dir());
    let page = f.folder("remove", &docs).await;
    assert!(page.contains("已經不在清單裡"));
}

#[tokio::test]
async fn a_shared_folder_is_chosen_without_typing_its_path() {
    let (f, _dir, root) = boxed(Boxed::new(Ok(()))).await;
    assert!(f.page(PAGE).await.contains("&amp;agent=1&amp;shared=1\""));
    let docs = root.join("docs");
    let docs = docs.to_str().unwrap();
    let encoded: String = docs.bytes().map(|b| format!("%{b:02x}")).collect();
    let page = f
        .page(&format!("folders?path={encoded}&agent=1&shared=1"))
        .await;
    assert!(page.contains("選擇共享資料夾</h1>"));
    assert!(page.contains("<form method=\"post\" action=\"folder\">"));
    assert!(page.contains("name=\"action\" value=\"add\""));
    // It stays the same choice on the way.
    assert!(
        page.contains("&#38;agent=1&#38;shared=1\">deep</a>"),
        "{page}"
    );
    assert!(page.contains("href=\"agent?agent=1#sandbox\">取消"));
    let form = [
        ("agent", "1"),
        ("shared", "1"),
        ("path", docs),
        ("action", "add"),
    ];
    assert!(f.act("folder", &form).await.contains("唯讀</small>"));

    // Other agents do not get it, but it is suggested.
    let work = root.join("work");
    let new = [
        ("name", "B"),
        ("kind", "claude"),
        ("path", work.to_str().unwrap()),
    ];
    let page = f.act("working-dir", &new).await;
    assert!(page.contains("name=\"sandbox\" value=\"on\" checked"));
    let mut without = new.to_vec();
    without.extend([("confirmed", "yes"), ("sandbox", "off")]);
    f.act("working-dir", &without).await;
    let o = f.engine.overview().await.unwrap();
    assert!(!o.agents[1].scope.sandbox && o.agents[1].scope.folders.is_empty());
    let page = f.page("agent?agent=2").await;
    assert!(page.contains("這個 agent 沒有沙箱") && !is_on(&page));
    f.act("sandbox", &[("agent", "2"), ("sandbox", "on")]).await;
    let page = f.page("agent?agent=2").await;
    assert!(is_on(&page) && page.contains(&format!("<option value=\"{docs}\">")));
}

#[tokio::test]
async fn seeing_less_stops_the_work_only_after_the_owner_agreed() {
    let agent = Boxed::new(Ok(()));
    let (f, _dir, root) = boxed(agent.clone()).await;
    let docs = root.join("docs");
    f.folder("add", &docs).await;
    f.link_second("1").await;
    f.say("me", "slow one").await;
    f.wait_for("status", "slow one").await;
    f.say_to(&f.second, "me", "slow two").await;
    f.wait_for("status", "slow two").await;

    let page = f.folder("remove", &docs).await;
    assert!(page.contains("還有 2 個工作沒有完成"), "{page}");
    // What the page sends again.
    assert!(page.contains("name=\"action\" value=\"remove\""));
    assert_eq!(f.scope().await.folders.len(), 1);
    assert_eq!(f.engine.overview().await.unwrap().running.len(), 2);

    // Seeing more leaves them alone.
    f.folder("open", &docs).await;
    assert_eq!(f.engine.overview().await.unwrap().running.len(), 2);

    let path = docs.to_str().unwrap();
    let agreed = [
        ("agent", "1"),
        ("path", path),
        ("action", "remove"),
        ("confirmed", "yes"),
    ];
    let page = f.act("folder", &agreed).await;
    assert!(page.contains("並停止 2 個工作"));
    // The agent only ends when it is stopped, and the next one waits for that.
    for (line, run) in [(&f.line, 3), (&f.second, 4)] {
        f.say_to(line, "me", "next").await;
        f.wait_for(&format!("run?id={run}"), "<p>完成").await;
        assert_eq!(agent.last(), (false, Some(vec![])));
        f.replied(line, "看得到的範圍").await;
        let replies = line.lock().unwrap().replies.join("");
        assert!(!replies.contains("docs"), "{replies}");
    }
}

#[tokio::test]
async fn any_change_ends_the_hour_but_not_the_yolo_mode() {
    let agent = Boxed::new(Ok(()));
    let (f, _dir, root) = boxed(agent.clone()).await;
    f.say("me", "ask-1").await;
    f.wait_for("status", "允許這一次").await;
    f.tap("me", "allow-hour:ask-1").await;
    f.wait_for("run?id=1", "ask-1 (ran)").await;
    assert!(f.page("status").await.contains("接下來 60 分鐘內"));
    // Allowed without asking, it is still in the sandbox.
    f.say("me", "ask-2").await;
    f.wait_for("run?id=2", "ask-2 (ran)").await;
    assert_eq!(agent.last().1, Some(vec![]));
    const ENDED: &str = "先前的「1 小時內都允許」已結束";
    let page = f.folder("add", &root.join("gone")).await;
    assert!(!page.contains(ENDED));
    let page = f.folder("add", &root.join("docs")).await;
    assert!(page.contains(ENDED));
    // There is nothing left to end.
    let page = f.folder("open", &root.join("docs")).await;
    assert!(!page.contains(ENDED));
    f.folder("close", &root.join("docs")).await;
    assert!(!f.page("status").await.contains("ask-again"));
    f.say("me", "ask-3").await;
    f.wait_for("status", "允許這一次").await;
    f.act("decide", &[("id", "ask-3"), ("decision", "allow")])
        .await;
    f.wait_for("run?id=3", "ask-3 (ran)").await;

    // Turning it off says what that means, the more so with the yolo mode.
    let off = [("agent", "1"), ("sandbox", "off")];
    let page = f.act("sandbox", &off).await;
    assert!(page.contains("可能讀得到這台電腦上") && !page.contains("yolo"));
    assert!(f.scope().await.sandbox);
    f.act("yolo", &[("agent", "1"), ("yolo", "on")]).await;
    let page = f.act("sandbox", &off).await;
    assert!(page.contains("yolo 模式也開啟中") && page.contains("不經詢問"));
    assert!(f.scope().await.sandbox);
    let agreed = [off[0], off[1], ("confirmed", "yes")];
    let page = f.act("sandbox", &agreed).await;
    assert!(!is_on(&page) && page.contains("已關閉沙箱。從下一個工作開始生效。"));
    assert!(page.contains("name=\"yolo\" value=\"on\" aria-describedby=\"yolo-note\" checked"));
    f.say("me", "ask-4").await;
    f.wait_for("run?id=4", "ask-4 (ran)").await;
    assert_eq!(agent.last(), (true, None));
    let page = f.page("settings").await;
    assert!(page.contains("沒有沙箱") && page.contains("可以在 agent 的頁面開啟沙箱"));
    // It is no problem, just said.
    assert_eq!(f.state().await["level"], "ok");

    let page = f.act("sandbox", &[("agent", "1"), ("sandbox", "on")]).await;
    assert!(is_on(&page) && page.contains("docs</code>"));
    f.say("me", "ask-5").await;
    f.wait_for("run?id=5", "ask-5 (ran)").await;
    assert_eq!(
        agent.last(),
        (false, Some(vec![(root.join("docs"), false)]))
    );
}

#[tokio::test]
async fn without_a_sandbox_that_is_said_and_everything_else_works() {
    for (why, reason, may_try) in [
        (NoSandbox::Unsupported, "不支援沙箱", false),
        (NoSandbox::NotInstalled, "sudo apt install bubblewrap", true),
    ] {
        let agent = Boxed::new(Err(why));
        // This also goes through the whole setup.
        let (f, _dir, root) = boxed(agent.clone()).await;
        assert!(!f.scope().await.sandbox);
        f.ask(1, "one").await;
        assert_eq!(agent.last(), (false, None));
        for path in ["settings", "status", PAGE] {
            let page = f.page(path).await;
            assert!(page.contains("沒有沙箱") && page.contains(reason), "{path}");
        }
        assert_eq!(f.state().await["level"], "ok");
        let page = f.page(PAGE).await;
        assert_eq!(page.contains("role=\"switch\""), may_try);
        let work = root.join("work");
        let new = [
            ("name", "B"),
            ("kind", "claude"),
            ("path", work.to_str().unwrap()),
        ];
        let page = f.act("working-dir", &new).await;
        assert!(page.contains("沒有沙箱：") && !page.contains("name=\"sandbox\""));
        let on = [("agent", "1"), ("sandbox", "on")];
        let page = f.act("sandbox", &on).await;
        assert!(!may_try || !is_on(&page));
        assert!(!f.scope().await.sandbox);

        // Once it works, it is there after looking again.
        agent.now(Ok(()));
        f.act("platform", &[("kind", "claude")]).await;
        f.wait_for(PAGE, "可以在 agent 的頁面開啟沙箱").await;
        assert!(is_on(&f.act("sandbox", &on).await));
    }
}

#[tokio::test]
async fn nothing_runs_when_the_sandbox_stops_working() {
    let agent = Boxed::new(Ok(()));
    let (f, _dir, root) = boxed(agent.clone()).await;
    agent.now(Err(NoSandbox::Broken));
    f.say("me", "one").await;
    f.reply_with("沙箱").await;
    assert!(agent.runs.lock().unwrap().is_empty());
    let page = f.wait_for("status", "沙箱無法使用").await;
    assert!(page.contains("現在無法處理訊息"));
    assert!(
        f.page(PAGE)
            .await
            .contains("沙箱無法使用，不會執行任何工作")
    );
    assert_eq!(f.state().await["level"], "attention");

    // A folder that is gone is named.
    agent.now(Ok(()));
    let docs = root.join("docs");
    f.folder("add", &docs).await;
    std::fs::rename(&docs, root.join("moved")).unwrap();
    f.say("me", "two").await;
    f.wait_for("run?id=2", "docs").await;
    assert!(agent.runs.lock().unwrap().is_empty());
    f.folder("remove", &docs).await;
    f.ask(3, "three").await;
    assert_eq!(agent.last().1, Some(vec![]));
    f.wait_for("status", "已連線，等你傳訊息").await;
}

#[tokio::test]
async fn a_directory_that_holds_too_much_gets_no_sandbox() {
    let f = Fixture::with(
        Boxed::new(Ok(())),
        keychain(),
        Arc::new(FakeTunnel {
            public_url: "https://fake.example".into(),
        }),
    )
    .await;
    f.begin().await;
    let data = f.dir.path().to_str().unwrap();
    let page = f.act("working-dir", &[("path", data)]).await;
    assert!(page.contains("沒有沙箱：") && page.contains("homepigeon 的資料"));
    let on = [("path", data), ("confirmed", "yes"), ("sandbox", "on")];
    let page = f.act("working-dir", &on).await;
    assert!(page.contains("homepigeon 的資料"));
    assert!(f.engine.overview().await.unwrap().agents.is_empty());
    f.act("working-dir", &[("path", data), ("confirmed", "yes")])
        .await;
    assert!(!f.scope().await.sandbox);
    let page = f.act("sandbox", &[("agent", "1"), ("sandbox", "on")]).await;
    assert!(page.contains("工作目錄：") && !is_on(&page));
}
