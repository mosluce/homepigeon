//! Manages the menu against a stand-in for LINE that remembers its menus.

mod fake_menus;

use std::{path::Path, sync::Arc};

use fake_menus::FakeMenus;
use homepigeon_channel_line::{
    client::{ApiError, Client},
    rich_menu::{MenuError, RichMenu, Shown},
};
use homepigeon_core::{channel::ChannelId, sensitive::Sensitive};
use homepigeon_store::{LineAccount, Saved, Store};
use serde_json::json;
use tokio::net::TcpListener;

struct Fixture {
    line: FakeMenus,
    url: String,
    menu: RichMenu,
    _dir: tempfile::TempDir,
}

fn client(url: &str) -> Client {
    Client::with_base_url(Sensitive::new("token".into()), url).unwrap()
}

impl Fixture {
    async fn new() -> Self {
        let line = FakeMenus::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = line.router();
        tokio::spawn(async move { axum::serve(listener, router).await });
        let (menu, _dir) = installation(&url).await;
        Self {
            line,
            url,
            menu,
            _dir,
        }
    }

    async fn shown(&self) -> Shown {
        self.menu.state().await.unwrap().shown
    }

    fn changes(&self) -> Vec<String> {
        std::mem::take(&mut self.line.lock().changes)
    }

    fn default(&self) -> Option<String> {
        self.line.lock().default.clone()
    }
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

/// With its own data directory.
async fn installation(url: &str) -> (RichMenu, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let id = ChannelId::new("line");
    link(&store, &id);
    (RichMenu::new(client(url), store, id).await.unwrap(), dir)
}

const CURRENT: Shown = Shown::Ours { outdated: false };

#[tokio::test]
async fn the_menu_is_created_once_and_removed_completely() {
    let f = Fixture::new().await;
    assert_eq!(f.shown().await, Shown::Nothing);
    f.menu.install(None).await.unwrap();
    assert_eq!(
        f.changes(),
        [
            "POST /v2/bot/richmenu",
            "POST /v2/bot/richmenu/richmenu-1/content",
            "POST /v2/bot/user/all/richmenu/richmenu-1",
        ]
    );
    assert_eq!(f.shown().await, CURRENT);
    {
        let line = f.line.lock();
        let image = include_bytes!("../assets/rich-menu.png");
        assert_eq!(line.menus[0].image.as_deref(), Some(&image[..]));
        let areas = line.menus[0].definition["areas"].as_array().unwrap();
        let actions: Vec<_> = areas.iter().map(|area| area["action"].clone()).collect();
        assert_eq!(
            actions,
            [
                json!({ "type": "message", "label": "新對話", "text": "/new" }),
                json!({ "type": "message", "label": "停止", "text": "/stop" }),
                json!({ "type": "message", "label": "狀態", "text": "/status" }),
            ]
        );
    }

    f.menu.install(None).await.unwrap();
    assert!(f.changes().is_empty());

    // Somebody took it down elsewhere. It is still there to be used again.
    f.line.lock().default = None;
    f.menu.install(None).await.unwrap();
    assert_eq!(f.changes(), ["POST /v2/bot/user/all/richmenu/richmenu-1"]);

    f.menu.remove().await.unwrap();
    assert!(f.line.ids().is_empty() && f.default().is_none());
    assert!(!f.menu.state().await.unwrap().created);
    f.changes();
    f.menu.remove().await.unwrap();
    assert!(f.changes().is_empty());
}

#[tokio::test]
async fn an_outdated_menu_is_replaced() {
    let f = Fixture::new().await;
    f.menu.install(None).await.unwrap();
    {
        // As if an earlier version with another image had made it.
        let mut line = f.line.lock();
        let name = &mut line.menus[0].definition["name"];
        let (prefix, _) = name.as_str().unwrap().rsplit_once(' ').unwrap();
        *name = json!(format!("{prefix} 0000000000000000"));
    }
    assert_eq!(f.shown().await, Shown::Ours { outdated: true });

    // The new one is in place before the old one goes.
    f.line.lock().refuse = Some(("DELETE", 500));
    f.menu.install(None).await.unwrap();
    assert_eq!(f.default().as_deref(), Some("richmenu-2"));
    assert_eq!(f.shown().await, CURRENT);
    f.line.lock().refuse = None;
    f.menu.install(None).await.unwrap();
    assert_eq!(f.line.ids(), ["richmenu-2"]);
}

#[tokio::test]
async fn a_failed_attempt_is_finished_later() {
    let f = Fixture::new().await;
    for (step, status) in [
        ("POST /v2/bot/richmenu/richmenu-1/content", 500),
        ("POST /v2/bot/user/all", 429),
    ] {
        f.line.lock().refuse = Some((step, status));
        for _ in 0..2 {
            let error = f.menu.install(None).await.unwrap_err();
            assert!(
                matches!(&error, MenuError::Line(ApiError::Refused { status: s, .. }) if *s == status),
                "{error:?}"
            );
        }
        // Nothing piles up, and nobody sees anything unfinished.
        assert_eq!(f.line.ids(), ["richmenu-1"]);
        assert_eq!(f.default(), None);
        assert!(f.menu.state().await.unwrap().created);
    }
    f.line.lock().refuse = None;
    f.menu.install(None).await.unwrap();
    assert_eq!(f.shown().await, CURRENT);
    assert_eq!(f.line.ids(), ["richmenu-1"]);
}

#[tokio::test]
async fn a_foreign_menu_needs_consent_and_comes_back() {
    let f = Fixture::new().await;
    f.line.add_foreign("shop", "Shop menu");
    let shown = f.shown().await;
    let expected = Shown::Foreign {
        id: "shop".into(),
        name: "Shop menu".into(),
    };
    assert_eq!(shown, expected);
    // Agreeing to replace one menu does not cover another.
    for replace in [None, Some(""), Some("earlier"), Some("other-tool")] {
        let error = f.menu.install(replace).await.unwrap_err();
        assert!(matches!(error, MenuError::NeedsConsent), "{replace:?}");
    }
    f.menu.remove().await.unwrap();
    assert!(f.changes().is_empty());

    f.menu.install(shown.foreign()).await.unwrap();
    assert_eq!(f.default().as_deref(), Some("richmenu-1"));
    assert_eq!(f.line.ids(), ["shop", "richmenu-1"]);
    f.menu.install(None).await.unwrap();
    f.menu.remove().await.unwrap();
    assert_eq!(f.default().as_deref(), Some("shop"));
    assert_eq!(f.line.ids(), ["shop"]);

    // It is gone by the time ours is removed.
    f.menu.install(Some("shop")).await.unwrap();
    f.line.lock().menus.retain(|menu| menu.id != "shop");
    f.menu.remove().await.unwrap();
    assert_eq!(f.default(), None);
    assert!(f.line.ids().is_empty());

    // Another service took over. Removing ours leaves that alone.
    f.menu.install(None).await.unwrap();
    f.line.add_foreign("new", "New menu");
    f.menu.remove().await.unwrap();
    assert_eq!(f.default().as_deref(), Some("new"));
    assert_eq!(f.line.ids(), ["new"]);
}

#[tokio::test]
async fn a_menu_of_another_tool_needs_consent() {
    let f = Fixture::new().await;
    f.line.lock().other_tool = true;
    let shown = f.shown().await;
    assert_eq!(shown, Shown::OtherTool);
    let error = f.menu.install(None).await.unwrap_err();
    assert!(matches!(error, MenuError::NeedsConsent));
    assert!(f.changes().is_empty());
    f.menu.install(shown.foreign()).await.unwrap();
    assert_eq!(f.shown().await, CURRENT);
    f.menu.remove().await.unwrap();
    assert_eq!(f.shown().await, Shown::OtherTool);
}

#[tokio::test]
async fn another_computers_menu_is_not_ours() {
    let f = Fixture::new().await;
    let (other, _dir) = installation(&f.url).await;
    other.install(None).await.unwrap();
    assert!(matches!(f.shown().await, Shown::Foreign { .. }));
    f.menu.remove().await.unwrap();
    assert_eq!(f.line.ids(), ["richmenu-1"]);
}

#[tokio::test]
async fn an_unreachable_line_is_reported() {
    let (menu, _dir) = installation("http://127.0.0.1:1").await;
    let error = menu.install(None).await.unwrap_err();
    assert!(matches!(error, MenuError::Line(ApiError::Unreachable)));
}
