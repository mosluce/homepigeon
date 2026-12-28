use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use homepigeon_channel_line::{
    client::Client,
    link::{LinkState, Pace, WebhookLink},
};
use homepigeon_core::{channel::ChannelId, sensitive::Sensitive, tunnel::TunnelStatus};
use homepigeon_store::{LineAccount, Note, Saved, Store};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::watch};
use tokio_util::sync::CancellationToken;

/// LINE's side of the settings.
#[derive(Default)]
struct Account {
    url: String,
    active: bool,
    reachable: bool,
    token_revoked: bool,
    updates: Vec<String>,
    tests: usize,
}

type Shared = Arc<Mutex<Account>>;

async fn read(State(line): State<Shared>) -> (StatusCode, Json<Value>) {
    let line = line.lock().unwrap();
    if line.token_revoked {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "message": "no" })));
    }
    if line.url.is_empty() {
        return (StatusCode::NOT_FOUND, Json(json!({ "message": "none" })));
    }
    let endpoint = json!({ "endpoint": line.url, "active": line.active });
    (StatusCode::OK, Json(endpoint))
}

async fn write(State(line): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
    let mut line = line.lock().unwrap();
    line.url = body["endpoint"].as_str().unwrap().to_string();
    let url = line.url.clone();
    line.updates.push(url);
    Json(json!({}))
}

async fn test(State(line): State<Shared>, Json(_): Json<Value>) -> Json<Value> {
    let mut line = line.lock().unwrap();
    line.tests += 1;
    Json(if line.reachable {
        json!({ "success": true, "statusCode": 200, "reason": "OK", "detail": "200" })
    } else {
        json!({ "success": false, "statusCode": 0, "reason": "COULD_NOT_CONNECT", "detail": "x" })
    })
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

struct Fixture {
    id: ChannelId,
    line: Shared,
    store: Arc<Store>,
    link: Arc<WebhookLink>,
    tunnel: watch::Sender<TunnelStatus>,
    state: watch::Receiver<LinkState>,
    shutdown: CancellationToken,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl Fixture {
    async fn start(dir: &Path, account: Account) -> Self {
        let store = Arc::new(Store::open(dir).unwrap());
        Self::of("line", store, account).await
    }

    async fn of(id: &str, store: Arc<Store>, account: Account) -> Self {
        let line = Arc::new(Mutex::new(account));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/v2/bot/channel/webhook/endpoint", get(read).put(write))
            .route("/v2/bot/channel/webhook/test", post(test))
            .with_state(line.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let id = ChannelId::new(id);
        link(&store, &id);
        let client = Client::with_base_url(Sensitive::new("t".into()), &base).unwrap();
        let quick = Duration::from_millis(20);
        let pace = Pace {
            calm: quick,
            waiting: quick,
            retry: quick,
            longest_retry: quick,
        };
        let link = Arc::new(WebhookLink::new(client, store.clone(), id.clone(), pace));
        let (tunnel, status) = watch::channel(TunnelStatus::Starting);
        let (sender, state) = watch::channel(LinkState::NoTunnel);
        let shutdown = CancellationToken::new();
        let (runner, stop) = (link.clone(), shutdown.clone());
        tokio::spawn(async move { runner.run(status, sender, stop).await });
        Self {
            id,
            line,
            store,
            link,
            tunnel,
            state,
            shutdown,
        }
    }

    fn online(&self, host: &str) {
        let public_url = format!("https://{host}");
        self.tunnel
            .send_replace(TunnelStatus::Online { public_url });
    }

    async fn reaches(&mut self, wanted: LinkState) {
        let mut last = self.state.clone();
        let wait = self.state.wait_for(|state| *state == wanted);
        let found = tokio::time::timeout(Duration::from_secs(10), wait).await;
        if found.is_err() {
            panic!("never {wanted:?}: {:?}", *last.borrow_and_update());
        }
    }

    async fn connects(&mut self, host: &str) {
        let path = homepigeon_channel_line::webhook_path(&self.id);
        let webhook_url = format!("https://{host}{path}");
        self.reaches(LinkState::Connected { webhook_url }).await;
    }

    fn replaced(&self) -> Option<String> {
        self.store.note(&self.id, Note::WebhookReplaced).unwrap()
    }

    fn line(&self) -> std::sync::MutexGuard<'_, Account> {
        self.line.lock().unwrap()
    }
}

fn working() -> Account {
    Account {
        active: true,
        reachable: true,
        ..Account::default()
    }
}

#[tokio::test]
async fn every_new_url_is_passed_on_even_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::start(dir.path(), working()).await;
    f.online("one.example");
    f.connects("one.example").await;
    f.tunnel
        .send_replace(TunnelStatus::Offline { reason: "x".into() });
    f.reaches(LinkState::NoTunnel).await;
    f.online("two.example");
    f.connects("two.example").await;
    let updates = [
        "https://one.example/line/webhook",
        "https://two.example/line/webhook",
    ];
    assert_eq!(f.line().updates, updates);
    // Tests are rationed.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.line().tests, 2);
    let url = f.line().url.clone();
    drop(f);

    let account = Account { url, ..working() };
    let mut f = Fixture::start(dir.path(), account).await;
    f.online("three.example");
    f.connects("three.example").await;
    assert_eq!(f.replaced(), None);
}

#[tokio::test]
async fn another_services_webhook_is_replaced_only_after_consent() {
    let dir = tempfile::tempdir().unwrap();
    let theirs = "https://shop.example/hook";
    let account = Account {
        url: theirs.into(),
        ..working()
    };
    let mut f = Fixture::start(dir.path(), account).await;
    f.online("one.example");
    let ask = LinkState::NeedsConsent {
        current: theirs.into(),
    };
    f.reaches(ask.clone()).await;
    // Consent to something else does not count.
    f.link
        .allow_replacing("https://old.example".into())
        .await
        .unwrap();
    f.online("two.example");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(*f.state.borrow(), ask);
    assert!(f.line().updates.is_empty());
    assert_eq!(f.line().tests, 0);

    f.link.allow_replacing(theirs.into()).await.unwrap();
    f.connects("two.example").await;
    let replaced = f.replaced();
    assert_eq!(replaced.as_deref(), Some(theirs));

    // Someone sets it back: that needs a new decision.
    f.line().url = theirs.into();
    f.reaches(ask).await;
}

#[tokio::test]
async fn the_owner_learns_what_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::start(dir.path(), Account::default()).await;
    f.online("one.example");
    f.reaches(LinkState::WebhookOff).await;
    f.line().active = true;
    let problem = "LINE 無法連到這台電腦：COULD_NOT_CONNECT x";
    f.reaches(LinkState::Problem(problem.into())).await;
    f.line().reachable = true;
    f.connects("one.example").await;
    f.line().token_revoked = true;
    let problem = "LINE 不接受 channel access token，請重新設定。";
    f.reaches(LinkState::Problem(problem.into())).await;
}

#[tokio::test]
async fn each_account_has_its_own_webhook_and_consent() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let theirs = "https://shop.example/hook";
    let taken = || Account {
        url: theirs.into(),
        ..working()
    };
    let mut a = Fixture::of("line", store.clone(), taken()).await;
    let mut b = Fixture::of("b", store, taken()).await;
    let ask = LinkState::NeedsConsent {
        current: theirs.into(),
    };
    for f in [&mut a, &mut b] {
        f.online("one.example");
        f.reaches(ask.clone()).await;
    }
    a.link.allow_replacing(theirs.into()).await.unwrap();
    a.connects("one.example").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*b.state.borrow(), ask);
    assert_eq!(
        (a.replaced().as_deref(), b.replaced()),
        (Some(theirs), None)
    );
    b.link.allow_replacing(theirs.into()).await.unwrap();
    b.connects("one.example").await;
    assert_eq!(b.line().updates, ["https://one.example/line/b/webhook"]);

    // The address changes while LINE refuses the token of one.
    b.line().token_revoked = true;
    for f in [&a, &b] {
        f.online("two.example");
    }
    a.connects("two.example").await;
    let problem = "LINE 不接受 channel access token，請重新設定。";
    b.reaches(LinkState::Problem(problem.into())).await;
    b.line().token_revoked = false;
    b.connects("two.example").await;
}
