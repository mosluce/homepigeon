//! Runs the channel against a local stand-in for LINE, over real HTTP.

use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use homepigeon_channel_line::{
    LineChannel, Webhooks,
    client::{ApiError, Client},
    webhook_path,
};
use homepigeon_core::{
    channel::{Channel, ChannelId, ChatId, InboundBody, Outbound, ReplyHandle, SendError},
    sensitive::Sensitive,
};
use homepigeon_store::{Gatekeeper, LineAccount, Saved, Store};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const SECRET: &str = "channel-secret";
const TOKEN: &str = "access-token";

fn secret(value: &str) -> Sensitive<String> {
    Sensitive::new(value.into())
}

fn text(value: &str) -> Outbound {
    Outbound {
        note: None,
        text: secret(value),
        buttons: vec![],
    }
}

/// Answers with the queued responses, then with `200 {}`.
#[derive(Clone, Default)]
struct FakeLine {
    answers: Arc<Mutex<VecDeque<(u16, Value)>>>,
    requests: Arc<Mutex<Vec<(String, HeaderMap, Value)>>>,
}

impl FakeLine {
    async fn start(answers: &[(u16, Value)]) -> (Self, String) {
        let line = Self::default();
        line.answers.lock().unwrap().extend(answers.iter().cloned());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(answer).with_state(line.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (line, url)
    }

    fn requests(&self) -> Vec<(String, HeaderMap, Value)> {
        self.requests.lock().unwrap().clone()
    }
}

async fn answer(
    State(line): State<FakeLine>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let request = (format!("{method} {uri}"), headers, body);
    line.requests.lock().unwrap().push(request);
    let next = line.answers.lock().unwrap().pop_front();
    let (status, body) = next.unwrap_or((200, json!({})));
    (StatusCode::from_u16(status).unwrap(), body.to_string())
}

/// Serves webhooks until `shutdown`.
async fn serve(shutdown: CancellationToken) -> (Arc<Webhooks>, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let webhooks = Arc::new(Webhooks::default());
    let served = webhooks.clone();
    tokio::spawn(async move { served.serve(listener, shutdown).await });
    (webhooks, url)
}

fn channel_of(id: &ChannelId, key: &str, base_url: &str, webhooks: &Arc<Webhooks>) -> LineChannel {
    let client = Client::with_base_url(secret(TOKEN), base_url).unwrap();
    LineChannel::new(id.clone(), secret(key), client, webhooks.clone())
}

async fn channel(base_url: &str) -> (LineChannel, String) {
    let (webhooks, url) = serve(CancellationToken::new()).await;
    (channel_of(&line(), SECRET, base_url, &webhooks), url)
}

fn line() -> ChannelId {
    ChannelId::new("line")
}

/// Adds an official account with the given id.
fn link(store: &Store, id: &ChannelId) {
    let Saved::Done(agent) = store
        .add_agent(id.as_str(), "claude", Path::new("/work"), false)
        .unwrap()
    else {
        return;
    };
    let account = LineAccount {
        channel: id.clone(),
        ..LineAccount::new(id.as_str().into(), String::new(), String::new())
    };
    store.add_line_account(&account, agent).unwrap();
}

/// A running webhook that stores into `dir`.
struct Webhook {
    store: Arc<Store>,
    url: String,
    shutdown: CancellationToken,
}

impl Webhook {
    async fn start(dir: &Path) -> Self {
        let store = Arc::new(Store::open(dir).unwrap());
        link(&store, &line());
        let shutdown = CancellationToken::new();
        let (webhooks, url) = serve(shutdown.clone()).await;
        let channel = channel_of(&line(), SECRET, "http://127.0.0.1:1", &webhooks);
        let sink = Arc::new(Gatekeeper::new(store.clone(), line(), "paired").unwrap());
        let stop = shutdown.clone();
        let gatekeeper = sink.clone();
        tokio::spawn(async move { channel.run(sink, stop).await.unwrap() });
        opened(&url, &line()).await;
        let webhook = Self {
            store,
            url,
            shutdown,
        };
        if gatekeeper.owner().borrow().is_none() {
            // Pair U1 the way a person does.
            let code = gatekeeper.start_pairing(false).unwrap().into_exposed();
            let message = json!({ "message": { "id": "0", "type": "text", "text": code } });
            assert_eq!(webhook.deliver(json!([event("pair", message)])).await, 200);
            assert_eq!(webhook.take(), Some(InboundBody::Action(secret("paired"))));
        }
        webhook
    }

    async fn post(&self, body: String, signature: Option<String>) -> u16 {
        let mut request = reqwest::Client::new()
            .post(format!("{}{}", self.url, webhook_path(&line())))
            .body(body);
        if let Some(signature) = signature {
            request = request.header("x-line-signature", signature);
        }
        request.send().await.unwrap().status().as_u16()
    }

    async fn deliver(&self, events: Value) -> u16 {
        let body = json!({ "destination": "bot", "events": events }).to_string();
        let signature = sign(&body);
        self.post(body, Some(signature)).await
    }

    fn take(&self) -> Option<InboundBody> {
        let event = self.store.next_event(&line()).unwrap()?;
        self.store.finish_event(event.id).unwrap();
        Some(event.body)
    }
}

impl Drop for Webhook {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Waits until the account receives messages.
async fn opened(url: &str, id: &ChannelId) {
    let url = format!("{url}{}", webhook_path(id));
    let client = reqwest::Client::new();
    let since = std::time::Instant::now();
    while client.post(&url).send().await.unwrap().status() == 404 {
        assert!(since.elapsed() < Duration::from_secs(5), "not opened");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn sign(body: &str) -> String {
    sign_with(SECRET, body)
}

fn sign_with(key: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    BASE64_STANDARD.encode(mac.finalize().into_bytes())
}

fn event(id: &str, change: Value) -> Value {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let mut event = json!({
        "type": "message",
        "mode": "active",
        "timestamp": u64::try_from(now.as_millis()).unwrap(),
        "source": { "type": "user", "userId": "U1" },
        "webhookEventId": id,
        "deliveryContext": { "isRedelivery": false },
        "replyToken": "reply-1",
        "message": { "id": "1", "type": "text", "text": "哈囉", "quoteToken": "q" },
    });
    for (key, value) in change.as_object().unwrap() {
        event[key] = value.clone();
    }
    event
}

#[tokio::test]
async fn a_signed_message_is_stored_before_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let webhook = Webhook::start(dir.path()).await;
    assert_eq!(webhook.deliver(json!([event("e1", json!({}))])).await, 200);

    let stored = webhook.store.next_event(&line()).unwrap().unwrap();
    assert_eq!(stored.sender.as_str(), "U1");
    assert_eq!(stored.chat.as_str(), "U1");
    assert_eq!(stored.reply, Some(ReplyHandle::new("reply-1")));
    assert_eq!(stored.body, InboundBody::Text(secret("哈囉")));
    assert!(stored.occurred_at.elapsed().unwrap() < Duration::from_secs(60));
}

#[tokio::test]
async fn unsigned_and_forged_requests_have_no_effect() {
    let dir = tempfile::tempdir().unwrap();
    let webhook = Webhook::start(dir.path()).await;
    let body = json!({ "events": [event("e1", json!({}))] }).to_string();
    assert_eq!(webhook.post(body.clone(), None).await, 401);
    let other = sign("something else");
    assert_eq!(webhook.post(body, Some(other)).await, 401);
    assert!(webhook.take().is_none());
}

#[tokio::test]
async fn lines_connection_check_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let webhook = Webhook::start(dir.path()).await;
    assert_eq!(webhook.deliver(json!([])).await, 200);
}

/// Sends only the headers, so an answer proves the body was not awaited.
async fn status_before_body(url: &str, headers: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let address = url.strip_prefix("http://").unwrap();
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let path = webhook_path(&line());
    let head = format!("POST {path} HTTP/1.1\r\nhost: x\r\n{headers}\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut start = [0; 12];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut start))
        .await
        .expect("no answer before the body")
        .unwrap();
    String::from_utf8(start.to_vec()).unwrap()
}

#[tokio::test]
async fn hopeless_requests_are_refused_without_reading_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let webhook = Webhook::start(dir.path()).await;
    let too_long = format!("content-length: {}\r\n", 1024 * 1024 + 1);
    let signed = format!("x-line-signature: x\r\n{too_long}");
    assert_eq!(
        status_before_body(&webhook.url, &signed).await,
        "HTTP/1.1 413"
    );
    let unsigned = "content-length: 100\r\n";
    assert_eq!(
        status_before_body(&webhook.url, unsigned).await,
        "HTTP/1.1 401"
    );
}

#[tokio::test]
async fn an_endless_body_is_cut_off() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().unwrap();
    let webhook = Webhook::start(dir.path()).await;
    let address = webhook.url.strip_prefix("http://").unwrap();
    let (mut from, mut to) = tokio::net::TcpStream::connect(address)
        .await
        .unwrap()
        .into_split();
    let path = webhook_path(&line());
    let head = format!(
        "POST {path} HTTP/1.1\r\nhost: x\r\nx-line-signature: x\r\n\
         transfer-encoding: chunked\r\n\r\n"
    );
    to.write_all(head.as_bytes()).await.unwrap();
    let writer = tokio::spawn(async move {
        let chunk = format!("10000\r\n{}\r\n", "x".repeat(0x10000));
        // Ends when the server closes the connection.
        while to.write_all(chunk.as_bytes()).await.is_ok() {}
    });
    let mut start = [0; 12];
    let answer = tokio::time::timeout(Duration::from_secs(10), from.read_exact(&mut start))
        .await
        .expect("the server kept reading");
    writer.abort();
    match answer {
        Ok(_) => assert_eq!(&start, b"HTTP/1.1 413"),
        // The server closed the connection with our data still unread. Windows
        // then drops the answer that was already on its way.
        Err(error) => assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ),
            "{error}"
        ),
    }
}

#[tokio::test]
async fn a_redelivered_event_is_stored_once_even_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let webhook = Webhook::start(dir.path()).await;
        assert_eq!(webhook.deliver(json!([event("e1", json!({}))])).await, 200);
        assert!(webhook.take().is_some());
    }
    let webhook = Webhook::start(dir.path()).await;
    let again = event("e1", json!({ "deliveryContext": { "isRedelivery": true } }));
    assert_eq!(webhook.deliver(json!([again])).await, 200);
    assert!(webhook.take().is_none());
}

#[tokio::test]
async fn a_failure_to_store_is_reported_to_line() {
    use homepigeon_core::channel::{EventSink, Inbound, NotStored};

    struct Full;
    #[async_trait::async_trait]
    impl EventSink for Full {
        async fn accept(&self, _: Vec<Inbound>) -> Result<(), NotStored> {
            Err(NotStored)
        }
    }
    let (channel, url) = channel("http://127.0.0.1:1").await;
    tokio::spawn(async move { channel.run(Arc::new(Full), CancellationToken::new()).await });
    opened(&url, &line()).await;
    let body = json!({ "events": [event("e1", json!({}))] }).to_string();
    let response = reqwest::Client::new()
        .post(format!("{url}{}", webhook_path(&line())))
        .header("x-line-signature", sign(&body))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 500);
}

#[tokio::test]
async fn only_direct_messages_and_button_taps_are_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let webhook = Webhook::start(dir.path()).await;
    let events = json!([
        event("stranger", json!({ "source": { "type": "user", "userId": "U2" } })),
        event("group", json!({ "source": { "type": "group", "groupId": "G", "userId": "U1" } })),
        event("room", json!({ "source": { "type": "room", "roomId": "R", "userId": "U1" } })),
        event("standby", json!({ "mode": "standby" })),
        event("follow", json!({ "type": "follow" })),
        { "type": "something new" },
        event("image", json!({ "message": { "id": "2", "type": "image" } })),
        event("tap", json!({ "type": "postback", "message": null, "postback": { "data": "show:1" } })),
        event("text", json!({})),
    ]);
    assert_eq!(webhook.deliver(events).await, 200);
    assert_eq!(webhook.take(), Some(InboundBody::Unsupported));
    assert_eq!(webhook.take(), Some(InboundBody::Action(secret("show:1"))));
    assert_eq!(webhook.take(), Some(InboundBody::Text(secret("哈囉"))));
    assert_eq!(webhook.take(), None);
}

#[tokio::test]
async fn nothing_else_is_served() {
    let dir = tempfile::tempdir().unwrap();
    let webhook = Webhook::start(dir.path()).await;
    for (path, status) in [
        ("/healthz", 200),
        ("/", 404),
        ("/console", 404),
        ("/line/webhook", 404),
        ("/api/x", 404),
    ] {
        let response = reqwest::get(format!("{}{path}", webhook.url))
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{path}");
    }
}

#[tokio::test]
async fn accounts_share_the_address_but_not_the_secret() {
    use homepigeon_core::channel::{EventSink, Inbound, NotStored};

    #[derive(Default)]
    struct Seen(Mutex<Vec<String>>);
    #[async_trait::async_trait]
    impl EventSink for Seen {
        async fn accept(&self, events: Vec<Inbound>) -> Result<(), NotStored> {
            let channels = events.iter().map(|e| e.channel.as_str().to_string());
            self.0.lock().unwrap().extend(channels);
            Ok(())
        }
    }
    let (webhooks, url) = serve(CancellationToken::new()).await;
    let seen = Arc::new(Seen::default());
    let start = |id: &ChannelId, key: &str| {
        let channel = channel_of(id, key, "http://127.0.0.1:1", &webhooks);
        let stop = CancellationToken::new();
        let (sink, token) = (seen.clone(), stop.clone());
        let task = tokio::spawn(async move { channel.run(sink, token).await });
        (stop, task)
    };
    let post = async |path: &str, key: &str| {
        let body = json!({ "events": [event("e", json!({}))] }).to_string();
        let request = reqwest::Client::new()
            .post(format!("{url}{path}"))
            .header("x-line-signature", sign_with(key, &body))
            .body(body);
        request.send().await.unwrap().status().as_u16()
    };
    let (a, b) = (line(), ChannelId::new("b"));
    let _a = start(&a, "secret of a");
    opened(&url, &a).await;
    assert_eq!(post("/line/b/webhook", "secret of b").await, 404);
    let (stop, task) = start(&b, "secret of b");
    opened(&url, &b).await;

    assert_eq!(post("/line/webhook", "secret of a").await, 200);
    assert_eq!(post("/line/b/webhook", "secret of b").await, 200);
    assert_eq!(post("/line/webhook", "secret of b").await, 401);
    assert_eq!(post("/line/b/webhook", "secret of a").await, 401);
    for unknown in ["/line/line/webhook", "/line/c/webhook", "/line//webhook"] {
        assert_eq!(post(unknown, "secret of a").await, 404, "{unknown}");
    }
    assert_eq!(*seen.0.lock().unwrap(), ["line", "b"]);

    stop.cancel();
    task.await.unwrap().unwrap();
    assert_eq!(post("/line/b/webhook", "secret of b").await, 404);
    assert_eq!(post("/line/webhook", "secret of a").await, 200);
}

#[tokio::test]
async fn a_reply_uses_the_token_and_never_the_push_api() {
    let (line, url) = FakeLine::start(&[]).await;
    let (channel, _) = channel(&url).await;
    channel
        .reply(ReplyHandle::new("r1"), &text("好"))
        .await
        .unwrap();

    let requests = line.requests();
    assert_eq!(requests.len(), 1);
    let (target, headers, body) = &requests[0];
    assert_eq!(target, "POST /v2/bot/message/reply");
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    assert_eq!(
        *body,
        json!({ "replyToken": "r1", "messages": [{ "type": "text", "text": "好" }] })
    );
}

#[tokio::test]
async fn reply_failures_are_told_apart() {
    let message = |m: &str| json!({ "message": m });
    for (status, body, expected) in [
        (
            400,
            message("Invalid reply token"),
            SendError::HandleRejected,
        ),
        (
            429,
            message("You have reached your monthly limit."),
            SendError::QuotaExceeded,
        ),
        (500, message("oops"), SendError::Uncertain),
        (
            400,
            message("The request body has 1 error(s)"),
            SendError::Rejected(
                "LINE refused the request (400): The request body has 1 error(s)".into(),
            ),
        ),
        (
            401,
            message("x"),
            SendError::Rejected("LINE did not accept the channel access token".into()),
        ),
    ] {
        let (line, url) = FakeLine::start(&[(status, body)]).await;
        let (channel, _) = channel(&url).await;
        let result = channel.reply(ReplyHandle::new("r"), &text("x")).await;
        assert_eq!(result, Err(expected));
        // A reply that may have arrived must not be repeated automatically.
        assert_eq!(line.requests().len(), 1);
    }
}

#[tokio::test]
async fn an_unreachable_line_is_a_definite_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let (channel, _) = channel(&closed).await;
    let result = channel.reply(ReplyHandle::new("r"), &text("x")).await;
    assert_eq!(
        result,
        Err(SendError::Rejected("LINE could not be reached".into()))
    );
}

#[tokio::test]
async fn an_uncertain_push_is_repeated_with_the_same_key() {
    let conflict = (409, json!({ "message": "already accepted" }));
    let (line, url) = FakeLine::start(&[(500, json!({})), conflict]).await;
    let (channel, _) = channel(&url).await;
    channel.push(&ChatId::new("U1"), &text("好")).await.unwrap();
    let requests = line.requests();
    assert_eq!(requests.len(), 2);
    let key = |i: usize| requests[i].1["x-line-retry-key"].clone();
    assert_eq!(key(0), key(1));
    assert_eq!(requests[0].2["to"], "U1");
}

#[tokio::test]
async fn the_loading_animation_is_requested() {
    let (line, url) = FakeLine::start(&[(202, json!({}))]).await;
    let (channel, _) = channel(&url).await;
    channel.show_busy(&ChatId::new("U1")).await.unwrap();
    let (target, _, body) = line.requests().remove(0);
    assert_eq!(target, "POST /v2/bot/chat/loading/start");
    assert_eq!(body, json!({ "chatId": "U1", "loadingSeconds": 60 }));
}

#[tokio::test]
async fn account_and_webhook_settings_can_be_managed() {
    let (line, url) = FakeLine::start(&[
        (200, json!({ "userId": "B", "basicId": "@b", "displayName": "Bot", "chatMode": "bot" })),
        (404, json!({ "message": "Webhook endpoint not found" })),
        (200, json!({})),
        (200, json!({ "endpoint": "https://e.com/line/webhook", "active": false })),
        (200, json!({ "success": false, "statusCode": 502, "reason": "ERROR_STATUS_CODE", "detail": "502" })),
        (401, json!({ "message": "Authentication failed" })),
    ])
    .await;
    let client = Client::with_base_url(secret(TOKEN), &url).unwrap();
    assert_eq!(client.bot_info().await.unwrap().display_name, "Bot");
    assert_eq!(client.webhook_endpoint().await, Ok(None));
    client
        .set_webhook_endpoint("https://e.com/line/webhook")
        .await
        .unwrap();
    let endpoint = client.webhook_endpoint().await.unwrap().unwrap();
    assert!(!endpoint.active);
    let test = client.test_webhook(&endpoint.url).await.unwrap();
    assert!(!test.success && test.status_code == 502);
    assert_eq!(client.bot_info().await, Err(ApiError::InvalidToken));

    let targets: Vec<_> = line.requests().into_iter().map(|r| r.0).collect();
    assert_eq!(targets[2], "PUT /v2/bot/channel/webhook/endpoint");
    assert_eq!(targets[4], "POST /v2/bot/channel/webhook/test");
}
