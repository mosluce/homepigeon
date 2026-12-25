use std::{path::Path, time::Duration};

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest, Decision, SessionId},
    channel::ChatId,
    sensitive::Sensitive,
};

use super::*;
use crate::{
    Choice, Delivery, Gatekeeper, Queueing, Retention, RunEnd, SavedSession, StoreError, migrate,
    tests::link,
};

const ACCOUNT: (&str, &str) = (
    "line_account",
    r#"{"user_id":"U1","basic_id":"@one","name":"One"}"#,
);

fn set(settings: &[(&str, &str)]) -> String {
    let set = |(key, value): &(&str, &str)| {
        format!("INSERT INTO settings (key, value) VALUES ('{key}', '{value}');")
    };
    settings.iter().map(set).collect()
}

/// Data in an older format.
fn old(dir: &Path, format: usize, statements: &str) {
    let store = Store::open_with(dir, &migrate::MIGRATIONS[..format]).unwrap();
    store.connection().execute_batch(statements).unwrap();
}

/// What an upgrade leaves of the settings and the owner, from any format.
fn upgraded(settings: &[(&str, &str)], more: &str) -> Vec<Store> {
    let upgrade = |format| {
        let dir = tempfile::tempdir().unwrap();
        old(dir.path(), format, &(set(settings) + more));
        let store = Store::open(dir.path()).unwrap();
        let moved = "SELECT count(*) FROM settings WHERE key LIKE 'line_%' OR key LIKE 'push%'
                                                       OR key = 'link_verified'";
        assert_eq!(number(&store, moved), 0);
        store
    };
    [1, 2].map(upgrade).into()
}

fn number(store: &Store, query: &str) -> i64 {
    let connection = store.connection();
    connection.query_row(query, [], |row| row.get(0)).unwrap()
}

fn id(text: &str) -> ChannelId {
    ChannelId::new(text)
}

#[test]
fn an_upgrade_keeps_a_finished_account() {
    let settings = [
        ACCOUNT,
        ("link_verified", "yes"),
        ("line_webhook_ours", "https://a/line/webhook\nhttps://b"),
        ("line_webhook_consent", ""),
        ("line_webhook_replaced", "https://theirs"),
        ("line_rich_menu_replaced", "menu"),
        ("push", "approvals"),
        ("push_quota_exhausted", "17"),
        ("webhook_port", "5"),
    ];
    let owner = "INSERT INTO owner VALUES (1, 'line', 'me', 7);";
    for store in upgraded(&settings, owner) {
        let line = id("line");
        assert_eq!(
            store.line_accounts().unwrap(),
            [LineAccount {
                channel: line.clone(),
                user_id: "U1".into(),
                basic_id: "@one".into(),
                name: "One".into(),
                verified: true,
            }]
        );
        for (note, expected) in [
            (Note::WebhookOurs, Some("https://a/line/webhook\nhttps://b")),
            (Note::WebhookConsent, None),
            (Note::WebhookReplaced, Some("https://theirs")),
            (Note::MenuReplaced, Some("menu")),
            (Note::Push, Some("approvals")),
            (Note::PushQuotaExhausted, Some("17")),
        ] {
            assert_eq!(store.note(&line, note).unwrap().as_deref(), expected);
        }
        let gatekeeper = Gatekeeper::new(store.into(), line, "").unwrap();
        assert_eq!(gatekeeper.owner().borrow().as_ref().unwrap().as_str(), "me");
    }
}

#[test]
fn an_upgrade_keeps_an_unfinished_setup() {
    for store in upgraded(&[ACCOUNT, ("link_verified", "")], "") {
        let account = &store.line_accounts().unwrap()[0];
        assert!(!account.verified);
        assert_eq!(store.note(&account.channel, Note::Push).unwrap(), None);
        assert_eq!(number(&store, "SELECT count(*) FROM owner"), 0);
    }
    // Without an account the agent stays, but answers nowhere yet.
    let agent = [("agent_kind", "codex"), ("working_dir", "/work")];
    let dir = tempfile::tempdir().unwrap();
    old(dir.path(), 1, &set(&agent));
    let store = Store::open(dir.path()).unwrap();
    assert!(store.line_accounts().unwrap().is_empty());
    assert_eq!(store.agents().unwrap()[0].name, "Codex");
    assert!(store.channel_agent(&id("line")).unwrap().is_none());
    // Older versions took this for no account as well.
    for store in upgraded(&[("line_account", "damaged")], "") {
        assert!(store.line_accounts().unwrap().is_empty());
    }
}

#[test]
fn a_failed_upgrade_changes_nothing() {
    for format in [1, 2] {
        let dir = tempfile::tempdir().unwrap();
        // Is in the way after the accounts were made.
        let more = "INSERT INTO owner VALUES (1, 'line', 'me', 7);
                    CREATE TABLE only_owner (x TEXT) STRICT;";
        old(dir.path(), format, &(set(&[ACCOUNT]) + more));
        assert!(matches!(
            Store::open(dir.path()),
            Err(StoreError::Sqlite(_))
        ));
        let store = Store::open_with(dir.path(), &migrate::MIGRATIONS[..format]).unwrap();
        assert_eq!(
            store.setting(ACCOUNT.0).unwrap().as_deref(),
            Some(ACCOUNT.1)
        );
        assert_eq!(number(&store, "SELECT singleton FROM owner"), 1);
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: std::sync::Arc<Store>,
    a: ChannelId,
    b: ChannelId,
}

impl Fixture {
    /// Two accounts, each with an agent of its own.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        link(&store, "a");
        link(&store, "b");
        Self {
            _dir: dir,
            store: store.into(),
            a: id("a"),
            b: id("b"),
        }
    }

    /// Adds an event from the owner, who has the same id everywhere.
    fn event(&self, channel: &ChannelId, event: i64) -> i64 {
        let channel = channel.as_str();
        let insert = format!(
            "INSERT INTO events (id, channel_id, event_id, sender_id, chat_id, kind, body,
                                 occurred_at, received_at)
             VALUES ({event}, '{channel}', 'e{event}', 'me', 'me', 'text', 't', 1, 1)"
        );
        self.store.connection().execute(&insert, []).unwrap();
        event
    }

    fn queue(&self, channel: &ChannelId, event: i64) -> i64 {
        let event = self.event(channel, event);
        match self.store.queue_run(event, 1, "waits").unwrap() {
            Queueing::Queued(run) => run,
            other => panic!("{other:?}"),
        }
    }

    /// A run in the account that asks for permission.
    fn ask(&self, channel: &ChannelId, event: i64, request: &str) -> i64 {
        let run = self.queue(channel, event);
        let started = self.store.start_next_run(channel).unwrap().unwrap();
        assert_eq!((started.id, &started.channel), (run, channel));
        let request = ApprovalRequest {
            id: ApprovalId::new(request),
            tool: "Bash".into(),
            input: Sensitive::new("{}".into()),
        };
        assert!(self.store.add_approval(run, &request).unwrap());
        run
    }

    fn pending(&self, channel: &ChannelId) -> usize {
        self.store.pending_approvals(channel).unwrap().len()
    }

    fn count(&self, what: &str) -> i64 {
        number(&self.store, &format!("SELECT count(*) FROM {what}"))
    }
}

#[test]
fn accounts_run_and_wait_on_their_own() {
    let f = Fixture::new();
    f.ask(&f.a, 1, "ra");
    f.queue(&f.a, 2);
    // Neither the running one nor the full queue of `a` is in its way.
    f.ask(&f.b, 3, "rb");
    assert_eq!(f.count("outbox WHERE channel_id = 'b'"), 0);
    let third = f.event(&f.a, 4);
    assert_eq!(f.store.queue_run(third, 1, "").unwrap(), Queueing::Full);

    let (a, b) = (
        f.store.workload(&f.a).unwrap(),
        f.store.workload(&f.b).unwrap(),
    );
    assert_eq!((a.queued, a.approvals, a.unfinished), (1, 1, Some(2)));
    assert_eq!((b.queued, b.approvals, b.unfinished), (0, 1, Some(3)));
    assert_eq!(f.store.next_event(&f.a).unwrap().unwrap().id, third);
    assert!(f.store.next_event(&f.b).unwrap().is_none());
    assert!(f.store.start_next_run(&f.b).unwrap().is_none());

    // The console sees both.
    let running = f.store.running_runs().unwrap();
    let names: Vec<_> = running.iter().map(|run| run.account.as_deref()).collect();
    assert_eq!(names, [Some("name of a"), Some("name of b")]);
    assert_eq!(f.store.all_pending_approvals().unwrap().len(), 2);
}

#[test]
fn requests_belong_to_one_account() {
    let f = Fixture::new();
    f.ask(&f.a, 1, "ra");
    f.ask(&f.b, 2, "rb");
    let (ra, rb) = (ApprovalId::new("ra"), ApprovalId::new("rb"));
    let decided = f.store.decide_approval(&f.b, &ra, Decision::Allow);
    assert!(!decided.unwrap());
    // The same person, but in the other chat.
    let tap = f.event(&f.b, 3);
    f.store
        .tap_approval(tap, &ra, Decision::Allow, "gone")
        .unwrap();
    assert_eq!(f.store.approval_decision(&ra).unwrap(), None);
    assert_eq!(
        f.count("outbox WHERE body = 'gone' AND channel_id = 'b'"),
        1
    );

    let stop = f.event(&f.a, 4);
    assert!(f.store.stop_requested(stop).unwrap());
    assert_eq!((f.pending(&f.a), f.pending(&f.b)), (0, 1));
    f.store.void_approvals(&f.a).unwrap();
    assert!(f.store.decide_approval(&f.b, &rb, Decision::Allow).unwrap());
}

#[test]
fn results_and_conversations_stay_in_their_account() {
    let f = Fixture::new();
    let (run_a, run_b) = (f.ask(&f.a, 1, "ra"), f.ask(&f.b, 2, "rb"));
    for (run, name) in [(run_a, "sa"), (run_b, "sb")] {
        let session = SavedSession {
            id: SessionId::new(name),
            working_dir: "/work".into(),
        };
        f.store.set_run_session(run, &session, &[]).unwrap();
        f.store.finish_run(run, RunEnd::Succeeded, name).unwrap();
    }
    let claimed = f.store.claim_result(&f.b, 0).unwrap().unwrap();
    assert_eq!(claimed.body.expose(), "sb");
    assert!(f.store.claim_result(&f.b, claimed.id).unwrap().is_none());
    assert!(
        f.store
            .claim_next(&f.b, &ChatId::new("me"))
            .unwrap()
            .is_none()
    );
    // Only the broker of `b` knows that nobody sends it any more.
    assert_eq!(f.store.release_claims(&f.a).unwrap(), 0);
    assert_eq!(f.store.release_claims(&f.b).unwrap(), 1);
    f.store.claim_next(&f.b, &ChatId::new("me")).unwrap();
    f.store
        .settle(claimed.id, false, Delivery::Accepted { last_page: true })
        .unwrap();

    f.queue(&f.b, 3);
    let next = f.store.start_next_run(&f.b).unwrap().unwrap();
    assert_eq!(next.session.unwrap().id.as_str(), "sb");
}

#[test]
fn a_restart_gives_up_work_of_one_account_at_a_time() {
    let f = Fixture::new();
    f.ask(&f.a, 1, "ra");
    f.ask(&f.b, 2, "rb");
    f.queue(&f.a, 3);
    f.queue(&f.b, 4);
    f.event(&f.b, 5);
    assert_eq!(f.store.interrupt_running(&f.a, "cut off").unwrap(), 1);
    let expire = |channel| {
        let limit = Duration::from_secs(1);
        f.store
            .expire_waiting(channel, SystemTime::now(), limit, "old")
            .unwrap()
    };
    assert_eq!(expire(&f.a), 1);
    assert_eq!(
        f.count("runs WHERE state = 'running' AND channel_id = 'b'"),
        1
    );
    assert_eq!(
        f.count("runs WHERE state = 'queued' AND channel_id = 'b'"),
        1
    );
    assert_eq!(f.count("outbox WHERE body = 'old' AND channel_id = 'b'"), 0);
    assert_eq!(expire(&f.b), 2);
}

#[test]
fn another_agent_takes_over_in_one_account_only() {
    let f = Fixture::new();
    f.ask(&f.a, 1, "ra");
    f.ask(&f.b, 2, "rb");
    let agent = f.store.channel_agent(&f.b).unwrap().unwrap().id;
    assert_eq!(
        f.store.choose_agent(&f.a, agent, true).unwrap(),
        Choice::Changed(1)
    );
    assert_eq!((f.pending(&f.a), f.pending(&f.b)), (0, 1));
    assert_eq!(f.store.workload(&f.b).unwrap().unfinished, Some(2));
}

#[test]
fn an_account_is_linked_once() {
    let f = Fixture::new();
    let agent = f.store.channel_agent(&f.a).unwrap().unwrap().id;
    let again = LineAccount::new("U-a".into(), "@x".into(), "x".into());
    assert_eq!(
        f.store.add_line_account(&again, agent).unwrap(),
        Linked::Already(id("a"))
    );
    let other = LineAccount::new("U-c".into(), "@c".into(), "c".into());
    assert_eq!(
        f.store.add_line_account(&other, 99).unwrap(),
        Linked::AgentGone
    );
    assert_eq!(f.store.line_accounts().unwrap().len(), 2);

    f.store.set_verified(&f.a).unwrap();
    f.store.set_verified(&f.b).unwrap();
    let mut account = f.store.line_account(&f.a).unwrap().unwrap();
    account.name = "new name".into();
    f.store.change_line_account(&account).unwrap();
    let verified = || -> Vec<_> {
        let accounts = f.store.line_accounts().unwrap();
        accounts.into_iter().map(|a| (a.name, a.verified)).collect()
    };
    assert_eq!(
        verified(),
        [("new name".into(), false), ("name of b".into(), true)]
    );
    f.store.verify_all_again().unwrap();
    assert!(verified().iter().all(|(_, verified)| !verified));

    f.store.set_note(&f.a, Note::Push, "approvals").unwrap();
    f.store.set_note(&f.a, Note::MenuReplaced, "").unwrap();
    assert_eq!(f.store.note(&f.b, Note::Push).unwrap(), None);
    assert_eq!(f.store.note(&f.a, Note::MenuReplaced).unwrap(), None);
}

#[test]
fn a_removed_account_leaves_only_its_history() {
    let f = Fixture::new();
    let store = &f.store;
    let owners = "INSERT INTO owner VALUES ('a', 'me', 1), ('b', 'me', 1);
                  INSERT INTO sessions VALUES ('a', 'me', 's', '/', 1), ('b', 'me', 's', '/', 1);";
    store.connection().execute_batch(owners).unwrap();
    let done = f.ask(&f.a, 1, "r1");
    store.finish_run(done, RunEnd::Succeeded, "result").unwrap();
    f.ask(&f.a, 2, "r2");
    f.queue(&f.a, 3);
    f.ask(&f.b, 4, "r4");

    let gatekeeper = Gatekeeper::new(store.clone(), id("a"), "").unwrap();
    gatekeeper.remove_account().unwrap();
    assert_eq!(*gatekeeper.owner().borrow(), None);
    for table in ["owner", "sessions", "channel_agents"] {
        assert_eq!(f.count(&format!("{table} WHERE channel_id = 'a'")), 0);
        assert_eq!(f.count(&format!("{table} WHERE channel_id = 'b'")), 1);
    }
    assert_eq!(f.count("outbox WHERE channel_id = 'a'"), 0);
    assert_eq!((f.pending(&f.a), f.pending(&f.b)), (0, 1));
    assert_eq!(store.workload(&f.a).unwrap().unfinished, None);
    assert!(store.line_account(&f.a).unwrap().is_none());
    let history = store.recent_runs(None, 10).unwrap();
    let shown: Vec<_> = history
        .iter()
        .map(|run| (run.account.as_deref().unwrap(), run.account_removed))
        .collect();
    let a = ("name of a", true);
    assert_eq!(shown, [("name of b", false), a, a, a]);

    // It can be linked again, as another one.
    let agent = store.agents().unwrap()[0].id;
    let again = LineAccount::new("U-a".into(), "@a".into(), "again".into());
    assert_eq!(store.add_line_account(&again, agent).unwrap(), Linked::Done);
    assert_ne!(again.channel, f.a);

    // Its name is needed as long as there are runs, and its id as long as
    // there are secrets.
    let clean = || {
        let later = SystemTime::now() + Duration::from_secs(60 * 86_400);
        store.clean_up(later, Retention::default()).unwrap();
        f.count("line_accounts WHERE channel_id = 'a'")
    };
    store
        .clean_up(SystemTime::now(), Retention::default())
        .unwrap();
    assert_eq!(store.accounts_with_secrets_left().unwrap(), [id("a")]);
    assert_eq!(clean(), 1);
    store.secrets_deleted(&f.a).unwrap();
    assert!(store.accounts_with_secrets_left().unwrap().is_empty());
    assert_eq!(clean(), 0);
    assert_eq!(f.count("line_accounts"), 2);
}

#[test]
fn notes_belong_to_one_account() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    link(&store, "a");
    link(&store, "b");
    let (a, b) = (id("a"), id("b"));
    for note in [
        Note::WebhookOurs,
        Note::WebhookConsent,
        Note::WebhookReplaced,
        Note::MenuReplaced,
        Note::Push,
        Note::PushQuotaExhausted,
    ] {
        store.set_note(&a, note, "1").unwrap();
        assert_eq!(store.note(&a, note).unwrap().as_deref(), Some("1"));
        assert_eq!(store.note(&b, note).unwrap(), None);
    }
}
